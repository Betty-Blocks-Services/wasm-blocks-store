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
