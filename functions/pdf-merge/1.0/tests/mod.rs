mod bindings {
    wasmtime_testing_helper::bindgen!("pdf-merge-world");

    wasmtime_testing_helper::setup!(PdfMergeWorld);
}

use std::sync::{Arc, Mutex};

use base64::{Engine, engine::general_purpose::STANDARD};
use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream, dictionary};
use wasmtime_testing_helper::http::hyper;

use bindings::betty_blocks_types::data_api::data_api::HelperContext;
use bindings::betty_blocks_types::types::types::{BettyModel, BettyProperty};
use bindings::betty_blocks_types::upload_file::upload_file::{Input, UploadResult};

const UPLOAD: &str = "betty-blocks-types:upload-file/upload-file@4.0.0";

fn helper_context() -> HelperContext {
    HelperContext {
        application_id: String::from("app"),
        action_id: String::from("action"),
        log_id: String::from("log"),
        encrypted_configurations: None,
        jwt: None,
    }
}

fn property(name: &str) -> Vec<BettyProperty> {
    vec![BettyProperty {
        name: String::from(name),
    }]
}

/// A PDF with one page per text, the font and page size inherited from the page tree (as many
/// generators write them), and its content streams compressed.
fn pdf(texts: &[&str]) -> Vec<u8> {
    let mut document = Document::with_version("1.6");
    let pages_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let mut kids = Vec::new();
    for text in texts {
        let content = Content {
            operations: vec![
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["F1".into(), 24.into()]),
                Operation::new("Td", vec![50.into(), 700.into()]),
                Operation::new("Tj", vec![Object::string_literal(*text)]),
                Operation::new("ET", vec![]),
            ],
        };
        let content_id =
            document.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
        kids.push(Object::Reference(document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
        })));
    }
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Count" => kids.len() as i64,
            "Kids" => kids,
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);
    document.compress();
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

/// The text on each page of `bytes`, in page order.
fn page_texts(bytes: &[u8]) -> Vec<String> {
    let document = Document::load_mem(bytes).unwrap();
    let count = document.get_pages().len() as u32;
    (1..=count)
        .map(|number| document.extract_text(&[number]).unwrap().trim().to_string())
        .collect()
}

/// Serves `/<name>` with the bytes of that file, and 404 for anything else. A file whose bytes are
/// `REDIRECT <location>` is served as a 302 to that location.
fn serve(files: Vec<(&'static str, Vec<u8>)>) -> wasmtime_testing_helper::http::HttpHandler {
    Box::new(move |request, _config| {
        let path = request.uri().path().trim_start_matches('/').to_string();
        let found = files
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, bytes)| bytes.clone());
        Box::pin(async move {
            request.into_body().await?;
            Ok(match found {
                Some(bytes) if bytes.starts_with(b"REDIRECT ") => hyper::Response::builder()
                    .status(302)
                    .header("location", &bytes[b"REDIRECT ".len()..])
                    .body(hyper::body::Bytes::new())
                    .unwrap(),
                Some(bytes) => hyper::Response::builder()
                    .body(hyper::body::Bytes::from(bytes))
                    .unwrap(),
                None => hyper::Response::builder()
                    .status(404)
                    .body(hyper::body::Bytes::new())
                    .unwrap(),
            })
        })
    })
}

/// Runs the step against the served files and returns its result and every upload it made.
fn run_merge(
    records: Vec<serde_json::Value>,
    files: Vec<(&'static str, Vec<u8>)>,
    file_name: Option<&str>,
) -> (Result<String, String>, Vec<Input>) {
    let uploads = Arc::new(Mutex::new(Vec::new()));
    let captured = uploads.clone();
    let mut harness = bindings::harness();
    harness.mock_http_handler(serve(files));
    harness.mock(
        UPLOAD,
        "upload",
        move |_context, (_helper, input): (HelperContext, Input)| {
            let size = STANDARD.decode(&input.file_base64).unwrap().len() as u64;
            captured.lock().unwrap().push(input);
            Ok((Ok::<_, String>(UploadResult {
                reference: String::from("reference-1"),
                file_size: size,
                message: None,
            }),))
        },
    );
    let mut component = bindings::instantiate(harness);
    // How a Value option holding a collection arrives (the canvas runs of this step and the ZIP step): { data: [...] }.
    let collection = serde_json::json!({ "data": records }).to_string();
    let result = component
        .component
        .betty_blocks_pdf_merge_pdf_merge()
        .call_pdf_merge(
            &mut component.store,
            &helper_context(),
            &collection,
            &property("file"),
            &BettyModel {
                name: String::from("Dossier"),
            },
            &property("merged"),
            file_name,
        )
        .unwrap();
    let uploads = std::mem::take(&mut *uploads.lock().unwrap());
    (result, uploads)
}

fn file(name: &str, path: &str) -> serde_json::Value {
    serde_json::json!({ "name": name, "url": format!("https://assets.example/{path}?signature=x") })
}

fn merged(upload: &Input) -> Vec<u8> {
    STANDARD.decode(&upload.file_base64).unwrap()
}

#[test]
fn merges_the_pdfs_of_a_collection_in_order_and_uploads_the_result() {
    let (result, uploads) = run_merge(
        vec![
            serde_json::json!({ "id": 1, "file": file("part 1.pdf", "a") }),
            serde_json::json!({ "id": 2, "file": null }),
            serde_json::json!({ "id": 3, "file": file("part 2.pdf", "b") }),
            serde_json::json!({ "id": 4, "file": file("part 3.pdf", "c") }),
        ],
        vec![
            ("a", pdf(&["one", "two"])),
            ("b", pdf(&["three"])),
            ("c", pdf(&["four", "five", "six"])),
        ],
        Some("Signed documents"),
    );
    assert_eq!(result.unwrap(), "reference-1");
    assert_eq!(uploads.len(), 1);
    let upload = &uploads[0];
    assert_eq!(upload.full_filename, "Signed documents.pdf");
    assert_eq!(upload.model.name, "Dossier");
    assert_eq!(upload.property.name, "merged");
    assert_eq!(
        page_texts(&merged(upload)),
        ["one", "two", "three", "four", "five", "six"]
    );
}

#[test]
fn a_single_pdf_gives_a_copy_of_its_pages() {
    let (result, uploads) = run_merge(
        vec![serde_json::json!({ "id": 1, "file": file("a.pdf", "a") })],
        vec![("a", pdf(&["only"]))],
        None,
    );
    assert_eq!(result.unwrap(), "reference-1");
    assert_eq!(uploads[0].full_filename, "merged.pdf");
    assert_eq!(page_texts(&merged(&uploads[0])), ["only"]);
}

#[test]
fn a_file_that_is_not_a_pdf_names_the_record_and_nothing_is_uploaded() {
    let (result, uploads) = run_merge(
        vec![
            serde_json::json!({ "id": 1, "file": file("a.pdf", "a") }),
            serde_json::json!({ "id": 2, "file": file("photo.png", "b") }),
        ],
        vec![("a", pdf(&["one"])), ("b", vec![0x89, b'P', b'N', b'G'])],
        None,
    );
    assert_eq!(
        result.unwrap_err(),
        "the file \"photo.png\" of record 2 is not a PDF file — remove it from the collection or replace it with a PDF"
    );
    assert!(uploads.is_empty());
}

#[test]
fn a_failed_download_is_an_error_and_nothing_is_uploaded() {
    let (result, uploads) = run_merge(
        vec![serde_json::json!({ "id": 1, "file": file("a.pdf", "missing") })],
        vec![],
        None,
    );
    let error = result.unwrap_err();
    assert!(
        error.starts_with("the file \"a.pdf\" of record 1: downloading"),
        "error was: {error}"
    );
    assert!(error.contains("HTTP status 404"), "error was: {error}");
    assert!(!error.contains("signature"), "error was: {error}");
    assert!(uploads.is_empty());
}

#[test]
fn an_empty_collection_is_an_error_and_nothing_is_uploaded() {
    let (result, uploads) = run_merge(vec![], vec![], None);
    let error = result.unwrap_err();
    assert!(error.contains("has no records"), "error was: {error}");
    assert!(uploads.is_empty());
}

#[test]
fn a_wrong_property_is_an_error() {
    let (result, uploads) = run_merge(
        vec![serde_json::json!({ "id": 1, "document": file("a.pdf", "a") })],
        vec![],
        None,
    );
    let error = result.unwrap_err();
    assert!(error.contains("no property \"file\""), "error was: {error}");
    assert!(uploads.is_empty());
}

#[test]
fn redirects_are_followed() {
    let (result, uploads) = run_merge(
        vec![
            serde_json::json!({ "id": 1, "file": file("a.pdf", "first") }),
            serde_json::json!({ "id": 2, "file": file("b.pdf", "b") }),
        ],
        vec![
            ("first", b"REDIRECT /second?sig=y".to_vec()),
            ("second", b"REDIRECT https://assets.example/a".to_vec()),
            ("a", pdf(&["one"])),
            ("b", pdf(&["two"])),
        ],
        None,
    );
    assert_eq!(result.unwrap(), "reference-1");
    assert_eq!(page_texts(&merged(&uploads[0])), ["one", "two"]);
}

#[test]
fn a_redirect_loop_is_an_error() {
    let (result, uploads) = run_merge(
        vec![serde_json::json!({ "id": 1, "file": file("a.pdf", "loop") })],
        vec![("loop", b"REDIRECT /loop".to_vec())],
        None,
    );
    let error = result.unwrap_err();
    assert!(
        error.contains("redirected more than 5 times"),
        "error was: {error}"
    );
    assert!(uploads.is_empty());
}

#[test]
fn an_upper_case_scheme_is_accepted() {
    let (result, uploads) = run_merge(
        vec![
            serde_json::json!({ "id": 1, "file": { "name": "a.pdf", "url": "HTTPS://assets.example/a" } }),
        ],
        vec![("a", pdf(&["one"]))],
        None,
    );
    assert_eq!(result.unwrap(), "reference-1");
    assert_eq!(page_texts(&merged(&uploads[0])), ["one"]);
}
