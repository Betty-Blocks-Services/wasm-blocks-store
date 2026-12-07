mod bindings {
    wasmtime_testing_helper::bindgen!("main");

    wasmtime_testing_helper::setup!(Main);
}

fn hash_text(
    algorithm: &str,
    text: &str,
    secret_key: Option<&str>,
    output_encoding: &str,
) -> Result<String, String> {
    let harness = bindings::harness();
    let mut component = bindings::instantiate(harness);
    component
        .component
        .betty_blocks_hash_text_hash_text()
        .call_hash_text(
            &mut component.store,
            algorithm,
            &String::from(text),
            secret_key,
            output_encoding,
        )
        .unwrap()
}

#[test]
fn hashes_with_sha256_through_a_real_component_instance() {
    assert_eq!(
        hash_text("sha256", "\"abc\"", None, "hex").unwrap(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn signs_with_hmac_sha256_through_a_real_component_instance() {
    // RFC 4231, test case 2.
    assert_eq!(
        hash_text(
            "hmac-sha256",
            "\"what do ya want for nothing?\"",
            Some("Jefe"),
            "base64"
        )
        .unwrap(),
        "W9zBRr9gdU5qBCQmCJV1x1oAPwidJzmDnexYuWTsOEM="
    );
}

#[test]
fn a_number_is_hashed_as_its_text_through_a_real_component_instance() {
    assert_eq!(
        hash_text("sha1", "42", Some(""), "hex").unwrap(),
        hash_text("sha1", "\"42\"", None, "hex").unwrap()
    );
}

#[test]
fn null_text_fails_with_a_readable_error() {
    let error = hash_text("sha256", "null", None, "hex").unwrap_err();
    assert!(error.contains("\"Text\" is empty"), "{error}");
}

#[test]
fn hmac_without_a_key_fails_with_a_readable_error() {
    let error = hash_text("hmac-sha256", "\"message\"", None, "hex").unwrap_err();
    assert!(error.contains("\"Secret key\" is empty"), "{error}");
}

#[test]
fn json_escapes_in_text_are_decoded_through_a_real_component_instance() {
    // The platform may send non-ASCII text JSON-escaped; it must hash as the characters, not as
    // the escape sequence.
    for (escaped, raw) in [
        ("\"caf\\u00e9\"", "\"café\""),
        ("\"\\ud83d\\ude00\"", "\"😀\""),
    ] {
        assert_eq!(
            hash_text("sha256", escaped, None, "hex").unwrap(),
            hash_text("sha256", raw, None, "hex").unwrap(),
            "{escaped}"
        );
    }
    // `printf 'café' | shasum -a 256`
    assert_eq!(
        hash_text("sha256", "\"caf\\u00e9\"", None, "hex").unwrap(),
        "850f7dc43910ff890f8879c0ed26fe697c93a067ad93a7d50f466a7028a9bf4e"
    );
}

#[test]
fn json_numbers_are_hashed_as_their_digits_through_a_real_component_instance() {
    assert_eq!(
        hash_text("sha256", " 42 ", None, "hex").unwrap(),
        hash_text("sha256", "\"42\"", None, "hex").unwrap()
    );
    assert_eq!(
        hash_text("sha256", "1e3", None, "hex").unwrap(),
        hash_text("sha256", "\"1e3\"", None, "hex").unwrap()
    );
}
