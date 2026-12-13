// Settings → Passkeys: runs the WebAuthn registration ceremony against
// oxidt-auth (/auth/passkey/enroll/*), then reloads to show the new passkey.
(function () {
    var form = document.querySelector("form[data-passkey-enroll]");
    if (!form) return;
    var errorBox = document.querySelector("[data-passkey-error]");
    var button = form.querySelector("button[type=submit]");
    var label = button.textContent;

    function fromB64url(value) {
        var b64 = value.replace(/-/g, "+").replace(/_/g, "/");
        var padded = b64 + "===".slice((b64.length + 3) % 4);
        var binary = atob(padded);
        var bytes = new Uint8Array(binary.length);
        for (var i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
        return bytes.buffer;
    }
    function toB64url(buffer) {
        var bytes = new Uint8Array(buffer);
        var binary = "";
        for (var i = 0; i < bytes.length; i++) binary += String.fromCharCode(bytes[i]);
        return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=/g, "");
    }
    async function post(url, body) {
        var response = await fetch(url, {
            method: "POST",
            credentials: "same-origin",
            headers: { "Content-Type": "application/json" },
            body: body === undefined ? undefined : JSON.stringify(body),
        });
        var data = await response.json().catch(function () { return {}; });
        if (!response.ok) throw new Error(data.error || "Request failed (" + response.status + ")");
        return data;
    }
    function showError(message) {
        errorBox.textContent = message;
        errorBox.classList.remove("hidden");
    }

    form.addEventListener("submit", async function (event) {
        event.preventDefault();
        errorBox.classList.add("hidden");
        if (!window.PublicKeyCredential || !navigator.credentials || !navigator.credentials.create) {
            showError(form.dataset.unsupported);
            return;
        }
        button.disabled = true;
        button.textContent = form.dataset.waiting;
        try {
            var raw = (await post("/auth/passkey/enroll/options")).options;
            var options = raw.publicKey || raw;
            options.challenge = fromB64url(options.challenge);
            if (options.user && typeof options.user.id === "string") options.user.id = fromB64url(options.user.id);
            if (options.excludeCredentials) {
                options.excludeCredentials = options.excludeCredentials.map(function (c) {
                    return Object.assign({}, c, { id: fromB64url(c.id) });
                });
            }
            var credential = await navigator.credentials.create({ publicKey: options });
            var name = form.elements.name.value.trim();
            var result = await post("/auth/passkey/enroll/verify", {
                name: name || null,
                credential: {
                    id: credential.id,
                    rawId: toB64url(credential.rawId),
                    type: credential.type,
                    response: {
                        attestationObject: toB64url(credential.response.attestationObject),
                        clientDataJSON: toB64url(credential.response.clientDataJSON),
                        transports: (credential.response.getTransports && credential.response.getTransports()) || [],
                    },
                },
            });
            if (!result.success) throw new Error(result.error || form.dataset.failed);
            window.location.reload();
        } catch (e) {
            showError(e.name === "NotAllowedError" ? form.dataset.cancelled : e.message);
            button.disabled = false;
            button.textContent = label;
        }
    });
})();
