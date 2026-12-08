mod bindings {
    wasmtime_testing_helper::bindgen!("main");

    wasmtime_testing_helper::setup!(Main);
}

use bindings::exports::betty_blocks::base64_text::base64_text::{Alphabet, Mode};

fn base64_text(mode: Mode, text: Option<&str>, alphabet: Alphabet) -> Result<String, String> {
    let harness = bindings::harness();
    let mut component = bindings::instantiate(harness);
    component
        .component
        .betty_blocks_base64_text_base64_text()
        .call_base64_text(&mut component.store, mode, text, alphabet)
        .unwrap()
}

#[test]
fn encodes_through_a_real_component_instance() {
    // A Basic auth header value for user "Aladdin", password "open sesame" (RFC 7617).
    assert_eq!(
        base64_text(
            Mode::Encode,
            Some("Aladdin:open sesame"),
            Alphabet::Standard
        )
        .unwrap(),
        "QWxhZGRpbjpvcGVuIHNlc2FtZQ=="
    );
}

#[test]
fn decodes_a_jwt_payload_through_a_real_component_instance() {
    assert_eq!(
        base64_text(Mode::Decode, Some("eyJzdWIiOiIxMjM0In0"), Alphabet::UrlSafe).unwrap(),
        "{\"sub\":\"1234\"}"
    );
}

#[test]
fn an_empty_text_variable_gives_an_empty_result() {
    assert_eq!(
        base64_text(Mode::Decode, None, Alphabet::Standard).unwrap(),
        ""
    );
    assert_eq!(
        base64_text(Mode::Encode, None, Alphabet::UrlSafe).unwrap(),
        ""
    );
}

#[test]
fn binary_data_fails_with_a_readable_error() {
    let error = base64_text(Mode::Decode, Some("iVBORw=="), Alphabet::Standard).unwrap_err();
    assert!(error.contains("not UTF-8 text"), "{error}");
}
