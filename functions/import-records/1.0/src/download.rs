//! Downloads the import file over `wasi:http`.

use std::time::Duration;

use serde_json::Value;
use waki::Client;

const MAX_REDIRECTS: usize = 5;
/// Larger files are refused before they fill the component's memory. The rows of a file this size
/// take minutes to write, close to the time an action may run.
const MAX_FILE_BYTES: usize = 100 * 1024 * 1024;
/// A server that does not answer fails the step instead of the action hanging. `waki` has no
/// timeout for the response itself, only for the connection.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// The URL of the Import file option, a Value option (`betty-value`, JSON) that takes a file or
/// text. A file arrives as `{"name": ..., "url": ...}` (the shape the native Send Mail step reads
/// from a file property) and gives its `url`. Text is a URL, as a JSON string or as it is. Checked
/// before anything else runs: it must be an http(s) URL.
pub fn file_url(value: &str) -> Result<String, String> {
    let url = match serde_json::from_str::<Value>(value.trim()) {
        Ok(Value::Object(file)) => url_of_file(&file)?,
        // A file turned into text (e.g. by an Expression step) is read as a file too.
        Ok(Value::String(text)) => match serde_json::from_str::<Value>(text.trim()) {
            Ok(Value::Object(file)) => url_of_file(&file)?,
            _ => text,
        },
        Ok(Value::Null) => String::new(),
        Ok(_) => {
            return Err(String::from(
                "The Import file must be a file (e.g. a file property) or the URL of a file",
            ));
        }
        // Not JSON: the URL as it was typed.
        Err(_) => value.to_string(),
    };
    check_url(&url).map(str::to_string)
}

fn url_of_file(file: &serde_json::Map<String, Value>) -> Result<String, String> {
    match file.get("url").and_then(Value::as_str) {
        Some(url) if !url.trim().is_empty() => Ok(url.to_string()),
        _ => Err(String::from(
            "The Import file has no url: select a file property of a record that has a file, or the URL of a file",
        )),
    }
}

fn check_url(url: &str) -> Result<&str, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err(String::from(
            "The Import file is empty: select a file (e.g. a file property) or fill in the URL of a file",
        ));
    }
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("https://") && !lower.starts_with("http://") {
        return Err(String::from(
            "The Import file is not a file with a url or a URL starting with https:// (or http://)",
        ));
    }
    Ok(url)
}

/// `url` with the characters a URI may not contain percent-encoded: spaces, non-ASCII, control
/// characters, double quotes, angle and curly brackets, backslash, caret, backtick and pipe. A file
/// URL can hold the file name as it is (`files/My import.csv`); a browser and the ActionsJS step's
/// `fetch` encode it, `waki` refuses it ("invalid uri character"). `%` and the reserved characters
/// (`/?#&=` and so on) are kept, so an already encoded URL does not change. A `%` that does not
/// start an escape (`50% off.csv`) is encoded. A `#` or `?` in a file name cannot be told apart from
/// a fragment or query, so it is kept.
fn encode(url: &str) -> String {
    let bytes = url.as_bytes();
    let mut encoded = String::with_capacity(url.len());
    for (index, &byte) in bytes.iter().enumerate() {
        let escape = byte == b'%'
            && bytes.get(index + 1).is_some_and(u8::is_ascii_hexdigit)
            && bytes.get(index + 2).is_some_and(u8::is_ascii_hexdigit);
        if byte.is_ascii_graphic() && !b"\"<>\\^`{|}".contains(&byte) && (byte != b'%' || escape) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// The URL a redirect points to: `location` as it is when it is absolute, else resolved against
/// the scheme and host of `from`.
fn resolve(from: &str, location: &str) -> String {
    let lower = location.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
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

/// A redirect from https to http would send the rest of the download unencrypted.
fn is_downgrade(from: &str, to: &str) -> bool {
    from.to_ascii_lowercase().starts_with("https://")
        && to.to_ascii_lowercase().starts_with("http://")
}

/// The body of the file at `url`, following up to five redirects.
pub fn download(url: &str) -> Result<Vec<u8>, String> {
    let mut current = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        let response = Client::new()
            .get(&encode(&current))
            .connect_timeout(CONNECT_TIMEOUT)
            .send()
            .map_err(|error| {
            format!(
                "Downloading the import file failed: {error}. Check that the URL is correct and reachable"
            )
        })?;
        let status = response.status_code();
        if (300..400).contains(&status) {
            let location = response
                .header("location")
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| {
                    format!("Downloading the import file failed: HTTP {status} without a Location")
                })?;
            let next = resolve(&current, location);
            if is_downgrade(&current, &next) {
                return Err(String::from(
                    "Downloading the import file failed: an https URL redirected to an http URL, which is not followed",
                ));
            }
            current = next;
            continue;
        }
        if !(200..300).contains(&status) {
            // Only a refusal can be an expired signed URL; a 404 or 500 is something else.
            let check = if status == 401 || status == 403 {
                "Check that the URL is correct and still valid (a signed file URL expires)"
            } else {
                "Check that the URL is correct and the file still exists"
            };
            return Err(format!(
                "Downloading the import file failed with HTTP {status}. {check}"
            ));
        }
        let length = response
            .header("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok());
        if length.is_some_and(|length| length > MAX_FILE_BYTES as u64) {
            return Err(too_large());
        }
        return read_body(MAX_FILE_BYTES, || {
            response
                .chunk(1024 * 1024)
                .map_err(|error| format!("Reading the downloaded import file failed: {error}"))
        });
    }
    Err(format!(
        "Downloading the import file failed: more than {MAX_REDIRECTS} redirects"
    ))
}

fn too_large() -> String {
    format!(
        "The import file is larger than {} MB: split it into smaller files",
        MAX_FILE_BYTES / 1024 / 1024
    )
}

/// The body read chunk by chunk, an error as soon as it is larger than `limit` (a server can
/// leave out the length, or send more than it says).
fn read_body(
    limit: usize,
    mut next: impl FnMut() -> Result<Option<Vec<u8>>, String>,
) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    while let Some(chunk) = next()? {
        body.extend_from_slice(&chunk);
        if body.len() > limit {
            return Err(too_large());
        }
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_body_over_the_limit_is_refused() {
        let chunks = || {
            let mut chunks = vec![b"abc".to_vec(), b"def".to_vec()].into_iter();
            move || Ok(chunks.next())
        };
        assert_eq!(read_body(6, chunks()).unwrap(), b"abcdef");
        assert!(read_body(5, chunks()).unwrap_err().contains("larger than"));
    }

    #[test]
    fn urls_must_be_http() {
        assert_eq!(
            check_url(" https://x.nl/a.csv ").unwrap(),
            "https://x.nl/a.csv"
        );
        assert!(check_url("").is_err());
        assert!(check_url("ftp://x").is_err());
        assert!(check_url("/public/a.csv").is_err());
    }

    #[test]
    fn a_file_gives_its_url_and_text_is_the_url() {
        let url = "https://x.nl/assets/files/My import.csv";
        // A file (property).
        assert_eq!(
            file_url(
                r#"{"name": "My import.csv", "url": "https://x.nl/assets/files/My import.csv"}"#
            )
            .unwrap(),
            url
        );
        // A file turned into text.
        assert_eq!(
            file_url(
                r#""{\"name\": \"a\", \"url\": \"https://x.nl/assets/files/My import.csv\"}""#
            )
            .unwrap(),
            url
        );
        // Text, as a JSON string or as it was typed.
        assert_eq!(
            file_url(r#"" https://x.nl/assets/files/My import.csv ""#).unwrap(),
            url
        );
        assert_eq!(file_url(url).unwrap(), url);

        assert!(
            file_url(r#"{"name": "a.csv", "url": ""}"#)
                .unwrap_err()
                .contains("has no url")
        );
        assert!(
            file_url(r#"{"name": "a.csv"}"#)
                .unwrap_err()
                .contains("has no url")
        );
        assert!(file_url("null").unwrap_err().contains("is empty"));
        assert!(file_url(r#""""#).unwrap_err().contains("is empty"));
        assert!(file_url("12").unwrap_err().contains("must be a file"));
        assert!(
            file_url(r#""a-file-reference""#)
                .unwrap_err()
                .contains("https://")
        );
    }

    #[test]
    fn characters_a_uri_may_not_contain_are_encoded() {
        assert_eq!(
            encode("https://x.nl/files/CSV import special characters"),
            "https://x.nl/files/CSV%20import%20special%20characters"
        );
        assert_eq!(encode("https://x.nl/é.csv"), "https://x.nl/%C3%A9.csv");
        assert_eq!(
            encode("https://x.nl/a%20b.csv?x=1&y=[2]#z"),
            "https://x.nl/a%20b.csv?x=1&y=[2]#z"
        );
        assert_eq!(
            encode("https://x.nl/50% off.csv"),
            "https://x.nl/50%25%20off.csv"
        );
        assert_eq!(encode("https://x.nl/a%2"), "https://x.nl/a%252");
    }

    #[test]
    fn redirects_are_resolved() {
        let from = "https://a.nl/dir/file.csv?x=1";
        assert_eq!(resolve(from, "https://b.nl/f"), "https://b.nl/f");
        assert_eq!(resolve(from, "/other"), "https://a.nl/other");
        assert_eq!(resolve(from, "//c.nl/f"), "https://c.nl/f");
        assert_eq!(resolve(from, "next.csv"), "https://a.nl/dir/next.csv");
        assert_eq!(resolve("https://a.nl", "f"), "https://a.nl/f");
        assert_eq!(
            resolve("https://a.nl/dl?next=/x/y", "f.csv"),
            "https://a.nl/f.csv"
        );
        assert_eq!(resolve(from, "?x=2"), "https://a.nl/dir/file.csv?x=2");
    }

    #[test]
    fn a_redirect_from_https_to_http_is_a_downgrade() {
        assert!(is_downgrade("https://a.nl/f", "http://a.nl/f"));
        assert!(is_downgrade("HTTPS://a.nl/f", "HTTP://b.nl/f"));
        assert!(!is_downgrade("https://a.nl/f", "https://b.nl/f"));
        assert!(!is_downgrade("http://a.nl/f", "http://b.nl/f"));
        assert!(!is_downgrade("http://a.nl/f", "https://b.nl/f"));
    }
}
