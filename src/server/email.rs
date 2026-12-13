//! Transactional mail uses inline styles and a presentation table for mail clients.
use auth::locale::Locale;

/// Both the heading and body are HTML. Escape any values from event payloads first.
pub(super) fn layout(locale: Locale, heading: &str, body: &str) -> String {
    let lang = locale.code();
    format!(
        r#"<!doctype html>
<html lang="{lang}">
<head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>{heading}</title></head>
<body style="margin:0;background:#f5f5f5;color:#171717;">
<table role="presentation" width="100%" cellpadding="0" cellspacing="0">
<tr><td align="center" style="padding:32px 12px;">
<table role="presentation" width="100%" cellpadding="0" cellspacing="0" style="max-width:460px;background:#fff;border:1px solid #dedede;border-radius:14px;">
<tr><td style="padding:28px;font:15px/1.5 -apple-system,BlinkMacSystemFont,'Segoe UI',Arial,sans-serif;overflow-wrap:anywhere;">
<strong style="color:#c2410c;">Thermite</strong>
<h1 style="margin:20px 0 12px;font-size:21px;line-height:1.3;">{heading}</h1>
{body}
</td></tr></table>
</td></tr></table>
</body></html>"#
    )
}

pub(super) fn sign_in(code: &str, minutes: u32, locale: Locale) -> (&'static str, String) {
    let subject = locale.pick(
        "Your Thermite sign-in code",
        "Dein Anmeldecode für Thermite",
    );
    let expiry = match locale {
        Locale::En => format!("Enter this code to sign in. It expires in {minutes} minutes."),
        Locale::De => format!("Gib diesen Code zum Anmelden ein. Er ist {minutes} Minuten gültig."),
    };
    let ignore = locale.pick(
        "If you didn’t request this code, you can ignore this email.",
        "Falls du diesen Code nicht angefordert hast, kannst du diese E-Mail ignorieren.",
    );
    // Auth supplies digits. Keep them together so copying preserves leading zeros.
    let body = format!(
        r#"<p>{expiry}</p>
<div style="margin:20px 0;padding:16px 0 16px 6px;background:#f5f5f5;border:1px solid #dedede;border-radius:8px;text-align:center;font:600 28px/36px Menlo,Consolas,monospace;letter-spacing:6px;">{code}</div>
<p style="margin:0;color:#525252;font-size:13px;">{ignore}</p>"#
    );
    (subject, layout(locale, subject, &body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localized_sign_in_keeps_the_code_copyable_and_out_of_the_subject() {
        for (locale, title, expiry, ignore) in [
            (Locale::En, "sign-in code", "7 minutes", "ignore this email"),
            (Locale::De, "Anmeldecode", "7 Minuten", "ignorieren"),
        ] {
            let (subject, html) = sign_in("012345", 7, locale);
            assert!(subject.contains(title) && !subject.contains("012345"));
            assert!(html.contains(&format!(r#"<html lang="{}">"#, locale.code())));
            assert!(html.contains(">012345</div>"));
            assert!(html.contains(expiry) && html.contains(ignore));
        }
    }
}
