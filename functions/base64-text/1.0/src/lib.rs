mod bindings {
    wit_bindgen::generate!({ generate_all });

    use crate::Base64Text;
    export!(Base64Text);
}

use std::borrow::Cow;

use base64::alphabet::{STANDARD, URL_SAFE};
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::{DecodeError, Engine};

use crate::bindings::exports::betty_blocks::base64_text::base64_text::{Alphabet, Guest, Mode};

struct Base64Text;

/// Standard base64 (RFC 4648 section 4: `+` and `/`). Output is padded, like the classic
/// base64_encode expression; input is accepted with or without padding, because some systems drop
/// the trailing `=`. Leftover bits in the last character are ignored (`Zh==` decodes to `f`), as
/// lenient decoders do, instead of refusing the value.
const STANDARD_ENGINE: GeneralPurpose = GeneralPurpose::new(
    &STANDARD,
    GeneralPurposeConfig::new()
        .with_encode_padding(true)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// URL-safe base64 (RFC 4648 section 5: `-` and `_`). Output has no padding, as in JWTs and URL
/// parameters; input is accepted with or without padding, and with leftover bits.
const URL_SAFE_ENGINE: GeneralPurpose = GeneralPurpose::new(
    &URL_SAFE,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

fn engine(alphabet: Alphabet) -> &'static GeneralPurpose {
    match alphabet {
        Alphabet::Standard => &STANDARD_ENGINE,
        Alphabet::UrlSafe => &URL_SAFE_ENGINE,
    }
}

/// Whether `text` only has URL-safe base64 characters (letters, digits, `-`, `_` and `=`).
fn only_url_safe_base64(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '='))
}

/// What to check when `text` does not decode. A JWT header always starts with `eyJ` (the base64
/// of `{"`), so other text with two dots (a domain name, a version number) is not called a JWT.
/// The alphabet hint is only given when the text decodes to text with the other alphabet, so
/// plain text with a `-` in it (`ORDER-12345`) is not sent the wrong way.
fn hint(text: &str, alphabet: Alphabet) -> &'static str {
    let parts = text.split('.').collect::<Vec<_>>();
    if parts.len() == 3
        && parts[0].starts_with("eyJ")
        && parts[..2]
            .iter()
            .all(|part| !part.is_empty() && only_url_safe_base64(part))
    {
        return " It looks like a whole JWT (three parts separated by \".\"): decode only the middle part, the payload, with \"Alphabet\" url-safe.";
    }
    let other = match alphabet {
        Alphabet::Standard => Alphabet::UrlSafe,
        Alphabet::UrlSafe => Alphabet::Standard,
    };
    let decodes_as_other = engine(other)
        .decode(text.as_bytes())
        .is_ok_and(|bytes| String::from_utf8(bytes).is_ok());
    match other {
        Alphabet::UrlSafe if decodes_as_other => {
            " It contains \"-\" or \"_\" and decodes as URL-safe base64: set \"Alphabet\" to url-safe."
        }
        Alphabet::Standard if decodes_as_other => {
            " It contains \"+\" or \"/\" and decodes as standard base64: set \"Alphabet\" to standard."
        }
        _ => " Check that \"Text\" holds base64 and not plain text, or set \"Mode\" to encode.",
    }
}

/// The character at byte `offset` of `compact` (the text without whitespace), and its position
/// (counting from 1) in the original `text`, so the builder can find it in what they passed in.
fn locate(text: &str, offset: usize) -> Option<(usize, char)> {
    let mut compact_offset = 0;
    for (position, c) in text.chars().enumerate() {
        if c.is_ascii_whitespace() {
            continue;
        }
        if offset < compact_offset + c.len_utf8() {
            return Some((position + 1, c));
        }
        compact_offset += c.len_utf8();
    }
    None
}

/// A readable reason for a decode error, with positions counted in the original `text`.
fn describe(error: DecodeError, text: &str) -> String {
    match error {
        DecodeError::InvalidByte(offset, _) | DecodeError::InvalidLastSymbol(offset, _) => {
            match locate(text, offset) {
                Some((position, c)) if c.is_control() => format!(
                    "character {position} (U+{:04X}) is not a base64 character",
                    u32::from(c)
                ),
                Some((position, '=')) => {
                    format!("character {position} is a \"=\", which may only be at the end")
                }
                Some((position, c)) => {
                    format!("character {position} (\"{c}\") is not a base64 character")
                }
                None => String::from("it has a character that is not a base64 character"),
            }
        }
        DecodeError::InvalidLength(_) => {
            String::from("it has the wrong length (a character too many or too few)")
        }
        DecodeError::InvalidPadding => String::from("the \"=\" padding at the end is wrong"),
    }
}

fn decode(text: &str, alphabet: Alphabet) -> Result<String, String> {
    // Line breaks and other whitespace are ignored: MIME-style base64 wraps at 76 characters, and
    // copied values often end in a newline.
    let compact: Cow<str> = if text.contains(|c: char| c.is_ascii_whitespace()) {
        Cow::Owned(text.split_ascii_whitespace().collect())
    } else {
        Cow::Borrowed(text)
    };
    let bytes = engine(alphabet)
        .decode(compact.as_bytes())
        .map_err(|error| {
            format!(
                "\"Text\" is not valid base64: {}.{}",
                describe(error, text),
                hint(&compact, alphabet)
            )
        })?;
    String::from_utf8(bytes).map_err(|_| {
        String::from(
            "\"Text\" is valid base64, but the decoded data is not UTF-8 text, so it cannot be returned as text. It is either a binary file (such as a PDF or an image), or text in another encoding (such as Latin-1 or Windows-1252). Keep a file as base64, e.g. to store it with a file step",
        )
    })
}

fn base64_text(mode: Mode, text: &str, alphabet: Alphabet) -> Result<String, String> {
    match mode {
        Mode::Encode => Ok(match alphabet {
            Alphabet::Standard => STANDARD_ENGINE.encode(text),
            Alphabet::UrlSafe => URL_SAFE_ENGINE.encode(text),
        }),
        Mode::Decode => decode(text, alphabet),
    }
}

impl Guest for Base64Text {
    fn base64_text(mode: Mode, text: Option<String>, alphabet: Alphabet) -> Result<String, String> {
        base64_text(mode, text.as_deref().unwrap_or_default(), alphabet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_the_rfc_4648_test_vectors() {
        for (text, expected) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(
                base64_text(Mode::Encode, text, Alphabet::Standard).unwrap(),
                expected
            );
            assert_eq!(
                base64_text(Mode::Decode, expected, Alphabet::Standard).unwrap(),
                text
            );
        }
    }

    #[test]
    fn matches_the_classic_expression_reference_example() {
        // base64_encode("test") >>> "dGVzdA==" and base64_decode(var:base64, "string") >>> "test"
        // (docs.bettyblocks.com/classic-docs/classic-expression-reference).
        assert_eq!(
            base64_text(Mode::Encode, "test", Alphabet::Standard).unwrap(),
            "dGVzdA=="
        );
        assert_eq!(
            base64_text(Mode::Decode, "dGVzdA==", Alphabet::Standard).unwrap(),
            "test"
        );
    }

    #[test]
    fn encodes_the_utf8_bytes_of_the_text() {
        // `printf 'café ✓' | base64`
        assert_eq!(
            base64_text(Mode::Encode, "café ✓", Alphabet::Standard).unwrap(),
            "Y2Fmw6kg4pyT"
        );
        assert_eq!(
            base64_text(Mode::Decode, "Y2Fmw6kg4pyT", Alphabet::Standard).unwrap(),
            "café ✓"
        );
    }

    #[test]
    fn url_safe_uses_dash_and_underscore_without_padding() {
        // UTF-8 bytes ef af bf 3f: `printf '\xef\xaf\xbf?' | base64` gives "76+/Pw==".
        let text = "\u{fbff}?";
        assert_eq!(
            base64_text(Mode::Encode, text, Alphabet::Standard).unwrap(),
            "76+/Pw=="
        );
        assert_eq!(
            base64_text(Mode::Encode, text, Alphabet::UrlSafe).unwrap(),
            "76-_Pw"
        );
        assert_eq!(
            base64_text(Mode::Decode, "76-_Pw", Alphabet::UrlSafe).unwrap(),
            text
        );
        assert_eq!(
            base64_text(Mode::Decode, "76-_Pw==", Alphabet::UrlSafe).unwrap(),
            text
        );
    }

    #[test]
    fn decoding_ignores_line_breaks_and_missing_padding() {
        assert_eq!(
            base64_text(Mode::Decode, "Zm9v\r\nYmE\n", Alphabet::Standard).unwrap(),
            "fooba"
        );
    }

    #[test]
    fn decoding_the_wrong_alphabet_says_which_one_to_pick() {
        let error = base64_text(Mode::Decode, "76-_Pw", Alphabet::Standard).unwrap_err();
        assert!(error.contains("set \"Alphabet\" to url-safe"), "{error}");

        let error = base64_text(Mode::Decode, "76+/Pw==", Alphabet::UrlSafe).unwrap_err();
        assert!(error.contains("set \"Alphabet\" to standard"), "{error}");
    }

    #[test]
    fn plain_text_with_a_dash_is_not_sent_to_the_other_alphabet() {
        let error =
            base64_text(Mode::Decode, "order-123 shipped!", Alphabet::Standard).unwrap_err();
        assert!(error.contains("set \"Mode\" to encode"), "{error}");
        assert!(!error.contains("url-safe"), "{error}");
    }

    #[test]
    fn text_that_does_not_decode_with_the_other_alphabet_gets_the_generic_hint() {
        for text in ["ORDER-12345", "my-value", "my_value!"] {
            let error = base64_text(Mode::Decode, text, Alphabet::Standard).unwrap_err();
            assert!(error.contains("set \"Mode\" to encode"), "{error}");
            assert!(!error.contains("url-safe"), "{error}");
        }
    }

    #[test]
    fn only_text_that_starts_like_a_jwt_header_is_called_a_jwt() {
        for text in ["www.example.com", "1.2.3"] {
            let error = base64_text(Mode::Decode, text, Alphabet::UrlSafe).unwrap_err();
            assert!(!error.contains("JWT"), "{error}");
            assert!(error.contains("set \"Mode\" to encode"), "{error}");
        }
    }

    #[test]
    fn an_invalid_character_is_located_in_the_text_as_passed_in() {
        let error = base64_text(Mode::Decode, "SGVsbG8!", Alphabet::Standard).unwrap_err();
        assert!(error.contains("character 8 (\"!\")"), "{error}");
        assert!(!error.contains(".."), "{error}");

        // The line break counts: the `!` is the ninth character of what the builder passed in.
        let error = base64_text(Mode::Decode, "SGVs\nbG8!", Alphabet::Standard).unwrap_err();
        assert!(error.contains("character 9 (\"!\")"), "{error}");

        let error = base64_text(Mode::Decode, "Zm9vé", Alphabet::Standard).unwrap_err();
        assert!(error.contains("character 5 (\"é\")"), "{error}");
    }

    #[test]
    fn a_wrong_length_is_named() {
        let error = base64_text(Mode::Decode, "Zm9vY", Alphabet::Standard).unwrap_err();
        assert!(error.contains("wrong length"), "{error}");
    }

    #[test]
    fn text_in_another_encoding_is_named() {
        // `printf 'caf\xe9' | base64`: café in Latin-1.
        let error = base64_text(Mode::Decode, "Y2Fm6Q==", Alphabet::Standard).unwrap_err();
        assert!(error.contains("not UTF-8 text"), "{error}");
        assert!(error.contains("another encoding"), "{error}");
    }

    #[test]
    fn whitespace_only_text_decodes_to_an_empty_result() {
        assert_eq!(
            base64_text(Mode::Decode, " \r\n\t", Alphabet::Standard).unwrap(),
            ""
        );
    }

    #[test]
    fn a_whole_jwt_says_to_decode_the_payload() {
        let error = base64_text(
            Mode::Decode,
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.c2ln",
            Alphabet::UrlSafe,
        )
        .unwrap_err();
        assert!(error.contains("decode only the middle part"), "{error}");
        assert_eq!(
            base64_text(Mode::Decode, "eyJzdWIiOiIxMjM0In0", Alphabet::UrlSafe).unwrap(),
            "{\"sub\":\"1234\"}"
        );
    }

    #[test]
    fn leftover_bits_in_the_last_character_are_ignored() {
        assert_eq!(
            base64_text(Mode::Decode, "Zh==", Alphabet::Standard).unwrap(),
            "f"
        );
        assert_eq!(
            base64_text(Mode::Decode, "Zh", Alphabet::UrlSafe).unwrap(),
            "f"
        );
    }

    #[test]
    fn decoding_plain_text_is_refused() {
        let error = base64_text(Mode::Decode, "hello world!", Alphabet::Standard).unwrap_err();
        assert!(error.contains("\"Text\" is not valid base64"), "{error}");
        assert!(error.contains("set \"Mode\" to encode"), "{error}");
    }

    #[test]
    fn decoding_binary_data_is_refused() {
        // A PNG signature: 89 50 4e 47.
        let error = base64_text(Mode::Decode, "iVBORw==", Alphabet::Standard).unwrap_err();
        assert!(error.contains("not UTF-8 text"), "{error}");
    }
}
