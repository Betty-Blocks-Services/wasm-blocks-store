//! Downloads a file over wasi:http, the way the native send-mail and store-file steps do, following
//! redirects (wasi:http does not).

use wstd::http::{BodyExt, Client, Request};

/// `url` without its query string, fragment and `user:password@`, for error messages. A file URL
/// from the file storage is signed in its query string, a temporary credential that must not end
/// up in logs. A secret inside the path cannot be recognised and is still shown.
pub fn display_url(url: &str) -> String {
    let url = match url.split_once("://") {
        // `user:password@` goes first: a password may itself hold a `?` or `#`.
        Some((scheme, rest)) => {
            let authority_end = rest.find('/').unwrap_or(rest.len());
            let host_start = rest[..authority_end].rfind('@').map_or(0, |at| at + 1);
            format!("{scheme}://{}", &rest[host_start..])
        }
        None => url.to_string(),
    };
    url.split(['?', '#']).next().unwrap_or_default().to_string()
}

/// The most redirects followed for one file.
const MAX_REDIRECTS: usize = 5;

/// True when `url` starts with `http://` or `https://`, in any case (a URL scheme is not
/// case-sensitive).
fn is_http(url: &str) -> bool {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// True when `url` starts with `https://`, in any case.
fn is_https(url: &str) -> bool {
    url.get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
}

/// True when a redirect from `from` to `to` drops TLS (https to plain http), which would send the
/// rest of the download unencrypted.
fn is_downgrade(from: &str, to: &str) -> bool {
    is_https(from) && !is_https(to)
}

/// The URL a redirect's `Location` points to: as it is when it is absolute, else resolved against
/// the scheme, host and path of `from`.
fn resolve(from: &str, location: &str) -> String {
    if is_http(location) {
        return location.to_string();
    }
    let (scheme, rest) = from.split_once("://").unwrap_or(("https", from));
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let host = rest.split('/').next().unwrap_or(rest);
    if let Some(path) = location.strip_prefix("//") {
        return format!("{scheme}://{path}");
    }
    if location.starts_with('?') {
        return format!("{scheme}://{rest}{location}");
    }
    if location.starts_with('/') {
        return format!("{scheme}://{host}{location}");
    }
    let base = match rest.rfind('/') {
        Some(index) if index > host.len() => &rest[..index],
        _ => host,
    };
    format!("{scheme}://{base}/{location}")
}

fn too_large(shown: &str, size: Option<u64>) -> String {
    let size = size
        .map(|size| format!(" ({size} bytes)"))
        .unwrap_or_default();
    format!(
        "downloading \"{shown}\"{size} goes over the {} bytes this step downloads in one run (all its downloads together) — use a smaller file, or fewer files",
        crate::MAX_TOTAL_BYTES
    )
}

/// Downloads `url` and returns its bytes. Fails when the body would make `budget` negative, so a
/// set of downloads cannot use more memory than the caller allows. A `Content-Length` over the
/// budget is refused before the body is read; without one, the body is read in chunks and the
/// download stops as soon as it passes the budget. Up to [`MAX_REDIRECTS`] redirects are followed;
/// messages show the URL from the record, not where it redirected to.
pub async fn download(client: &Client, url: &str, budget: &mut usize) -> Result<Vec<u8>, String> {
    let shown = display_url(url);
    if !is_http(url) {
        return Err(format!(
            "the file URL \"{shown}\" does not start with http:// or https://"
        ));
    }
    let mut current = url.to_string();
    let mut redirects = 0;
    let response = loop {
        let request = Request::get(current.as_str())
            .body(())
            .map_err(|error| format!("could not build a request for \"{shown}\": {error}"))?;
        let response = client
            .send(request)
            .await
            .map_err(|error| format!("downloading \"{shown}\" failed: {error}"))?;
        if !response.status().is_redirection() {
            break response;
        }
        let Some(location) = response
            .headers()
            .get("location")
            .and_then(|location| location.to_str().ok())
        else {
            break response;
        };
        if redirects == MAX_REDIRECTS {
            return Err(format!(
                "downloading \"{shown}\" failed: it redirected more than {MAX_REDIRECTS} times"
            ));
        }
        redirects += 1;
        let next = resolve(&current, location.trim());
        if !is_http(&next) {
            return Err(format!(
                "downloading \"{shown}\" failed: it redirected to a URL that is not http:// or https://"
            ));
        }
        if is_downgrade(&current, &next) {
            return Err(format!(
                "downloading \"{shown}\" failed: it redirected from https:// to plain http://, which would download the file unencrypted — check the file storage's address"
            ));
        }
        current = next;
    };
    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "downloading \"{shown}\" failed with HTTP status {status} — a file link from the file storage is signed and expires (often 403), so check that the file still exists and run the action again"
        ));
    }
    let body = response.into_body();
    if let Some(length) = body
        .content_length()
        .filter(|length| *length > *budget as u64)
    {
        return Err(too_large(&shown, Some(length)));
    }
    let mut body = body.into_boxed_body();
    let mut bytes = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame
            .map_err(|error| format!("reading the download of \"{shown}\" failed: {error}"))?;
        if let Ok(chunk) = frame.into_data() {
            *budget = budget
                .checked_sub(chunk.len())
                .ok_or_else(|| too_large(&shown, None))?;
            bytes.extend_from_slice(&chunk);
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scheme_is_not_case_sensitive() {
        assert!(is_http("HTTPS://x/a.pdf"));
        assert!(is_http("Http://x"));
        assert!(!is_http("ftp://x/a.pdf"));
        assert!(!is_http("https:/x"));
        assert!(!is_http("é"));
    }

    #[test]
    fn a_redirect_from_https_to_http_is_a_downgrade() {
        assert!(is_downgrade("https://x/a.pdf", "http://x/a.pdf"));
        assert!(is_downgrade("HTTPS://x/a.pdf", "Http://y/a.pdf"));
        assert!(!is_downgrade("https://x/a.pdf", "HTTPS://y/a.pdf"));
        assert!(!is_downgrade("http://x/a.pdf", "http://y/a.pdf"));
        assert!(!is_downgrade("http://x/a.pdf", "https://y/a.pdf"));
    }

    #[test]
    fn a_redirect_location_is_resolved() {
        let from = "https://a.example/files/x/report.pdf?sig=1";
        assert_eq!(
            resolve(from, "https://b.example/r.pdf"),
            "https://b.example/r.pdf"
        );
        assert_eq!(
            resolve(from, "//c.example/r.pdf"),
            "https://c.example/r.pdf"
        );
        assert_eq!(resolve(from, "/r.pdf"), "https://a.example/r.pdf");
        assert_eq!(resolve(from, "r.pdf"), "https://a.example/files/x/r.pdf");
        assert_eq!(
            resolve(from, "?sig=2"),
            "https://a.example/files/x/report.pdf?sig=2"
        );
        assert_eq!(
            resolve("https://a.example", "r.pdf"),
            "https://a.example/r.pdf"
        );
    }

    #[test]
    fn secrets_in_the_url_are_left_out_of_messages() {
        assert_eq!(
            display_url("https://x/a.zip?X-Amz-Signature=secret#f"),
            "https://x/a.zip"
        );
        assert_eq!(display_url("https://x/a.zip"), "https://x/a.zip");
        assert_eq!(
            display_url("https://user:secret@x.example/a.zip?s=1"),
            "https://x.example/a.zip"
        );
        assert_eq!(display_url("https://a@b@x.example"), "https://x.example");
        assert_eq!(display_url("not a url"), "not a url");
        assert_eq!(
            display_url("https://bob:p#ss?w@host.example/a.zip"),
            "https://host.example/a.zip"
        );
    }
}
