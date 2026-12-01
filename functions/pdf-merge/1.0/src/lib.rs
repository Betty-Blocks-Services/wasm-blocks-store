mod bindings {
    wit_bindgen::generate!({ generate_all });

    use crate::PdfMerge;
    export!(PdfMerge);
}

mod download;
mod files;
mod merge;
mod names;

use base64::{Engine, engine::general_purpose::STANDARD};

use crate::bindings::betty_blocks_types::data_api::data_api::HelperContext;
use crate::bindings::betty_blocks_types::types::types::{BettyModel, BettyProperty};
use crate::bindings::betty_blocks_types::upload_file::upload_file;
use crate::bindings::exports::betty_blocks::pdf_merge::pdf_merge::Guest;

/// The most bytes this step downloads in one run, summed over all files. A guard against running
/// out of memory; not a measured platform limit. Files are downloaded and merged one at a time, so
/// memory holds the current download, the merged objects so far, and at the end the written PDF and
/// its base64 copy for the upload.
pub const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;

/// A size in MB (of 1024 x 1024 bytes).
fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

/// The number between `<tag>` and `</tag>` in the storage's XML error, if there is one.
fn xml_number(error: &str, tag: &str) -> Option<u64> {
    let start = error.find(&format!("<{tag}>"))? + tag.len() + 2;
    let end = start + error[start..].find('<')?;
    error[start..end].trim().parse().ok()
}

/// The message for a failed upload. The file storage refuses a file larger than the maximum file
/// size set on the target file property in the data model, with S3's `EntityTooLarge` error and the
/// sizes in it (seen on a canvas with the ZIP step, 2026-11-24); that case is put in plain words.
/// Any other error is passed on with a hint.
fn upload_error(error: &str) -> String {
    if !error.contains("EntityTooLarge") {
        return format!(
            "storing the merged PDF failed: {error} — check that \"Property to save file into\" is a file property of \"Model to save file into\""
        );
    }
    let sizes = match (
        xml_number(error, "ProposedSize"),
        xml_number(error, "MaxSizeAllowed"),
    ) {
        (Some(size), Some(max)) => {
            format!(" ({} while it accepts {})", megabytes(size), megabytes(max))
        }
        _ => String::new(),
    };
    format!(
        "storing the merged PDF failed: it is larger than the maximum file size of \"Property to save file into\"{sizes} — raise that property's maximum file size in the data model, or merge fewer files"
    )
}

fn first_property(properties: Vec<BettyProperty>, label: &str) -> Result<BettyProperty, String> {
    properties
        .into_iter()
        .next()
        .ok_or_else(|| format!("\"{label}\" is empty — select a file property"))
}

fn run(
    helper_context: HelperContext,
    collection: String,
    property_source: Vec<BettyProperty>,
    model_target: BettyModel,
    property_target: Vec<BettyProperty>,
    file_name: Option<String>,
) -> Result<String, String> {
    let source = first_property(property_source, "Property to read PDFs from")?;
    let target = first_property(property_target, "Property to save file into")?;
    let records = files::records_in_collection(&collection)?;
    let files = files::files_in_records(&records, &source.name)?;

    let mut merger = merge::Merger::new();
    let mut budget = MAX_TOTAL_BYTES;
    let client = wstd::http::Client::new();
    // One file at a time: the download is freed once its pages are merged.
    for file in &files {
        let bytes = wstd::runtime::block_on(download::download(&client, &file.url, &mut budget))
            .map_err(|error| {
                format!(
                    "the file \"{}\" of record {}: {error}",
                    file.name, file.record
                )
            })?;
        merger.add(&bytes).map_err(|reason| {
            format!(
                "the file \"{}\" of record {} {reason} — remove it from the collection or replace it with a PDF",
                file.name, file.record
            )
        })?;
    }
    let pdf = merger.finish()?;

    let result = upload_file::upload(
        &helper_context,
        &upload_file::Input {
            model: model_target,
            property: target,
            file_base64: STANDARD.encode(&pdf),
            full_filename: names::pdf_file_name(file_name.as_deref()),
        },
    )
    .map_err(|error| upload_error(&error))?;
    Ok(result.reference)
}

struct PdfMerge;

impl Guest for PdfMerge {
    fn pdf_merge(
        helper_context: HelperContext,
        collection: String,
        property_source: Vec<BettyProperty>,
        model_target: BettyModel,
        property_target: Vec<BettyProperty>,
        file_name: Option<String>,
    ) -> Result<String, String> {
        run(
            helper_context,
            collection,
            property_source,
            model_target,
            property_target,
            file_name,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_refusal_is_explained_with_the_sizes() {
        let storage = "upload failed with status 400: <?xml version=\"1.0\"?><Error><Code>EntityTooLarge</Code><Message>Your proposed upload exceeds the maximum allowed size</Message><ProposedSize>14618555</ProposedSize><MaxSizeAllowed>10485760</MaxSizeAllowed></Error>";
        assert_eq!(
            upload_error(storage),
            "storing the merged PDF failed: it is larger than the maximum file size of \"Property to save file into\" (13.9 MB while it accepts 10.0 MB) — raise that property's maximum file size in the data model, or merge fewer files"
        );
        assert!(upload_error("boom").starts_with("storing the merged PDF failed: boom — check"));
    }
}
