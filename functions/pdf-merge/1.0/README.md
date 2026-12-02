# Merge PDFs

Merges the PDF files of a collection into one PDF, in the order of the collection, and returns a
file reference. A Wasm (Rust) counterpart of the classic action step **PDF merge** (`pdf_merge`),
which has no current-generation step yet.

> **After configuring:** add a Create Record or Update Record step on "Model to save file into" and
> put the result (`As`) in "Property to save file into". This step does not store the reference in
> a record.

**Status:** published with `bb functions publish` and run on a canvas of a test app (2026-11-30):
the step merged the PDFs of a collection and the result was stored, and the `FilePDFIcon` icon
shows. Re-published and run on a canvas again on 2026-12-01, after the code review fixes
(layers, catalog version, redirects, the record in download errors, upper-case schemes, a name of
only `.pdf`). Also built for `wasm32-wasip2`, unit-tested and component-tested (`cargo test -p
pdf-merge`: the built component runs with mocked downloads and a mocked upload), and PDFs made by
macOS (Quartz) were merged through the component and the result opened in macOS PDFKit with every
page in order.

## From the classic step

The classic step's options, as found on a classic action, and where they went:

| Classic option | Here |
|---|---|
| Collection (`collection`, a collection variable) | Collection to read PDFs from |
| Property (`property_id`, a PDF or file property of the collection's model) | Property to read PDFs from |
| File name (`filename`) | Name for the PDF file |
| Description (`description`) | Not used: `upload-file` takes no description |
| Store as download (`store_as_download`) | Not used: Wasm steps store a file through a file property, not in the downloads |
| As (`as`, a text variable with the file's URL, usually assigned to a file property next) | As, a file reference to save with a Create or Update step |

## Options

| Option | Notes |
|---|---|
| Collection to read PDFs from | A collection variable. A `Value` option limited to collections, with `allowLazyCollection: false`, not a `Collection` option: a `Collection` option passes the records as objects no generic WIT type can take (found with the ZIP step) |
| Property to read PDFs from | A file property of the collection's model |
| Model to save file into / Property to save file into | Where the reference will be saved. The upload needs them, so they must match the Create or Update step |
| Name for the PDF file | Default `merged`. `.pdf` is added unless the name already ends in it. Folders and control characters are removed; a name that is only `.pdf` becomes `merged.pdf` |
| As | The file reference of the merged PDF (Text) |

## Behaviour

- **Order:** the pages of the first record's PDF come first, then the next record's, in the
  order of the collection. Sort the collection to set the order.
- **Records without a file** (`null`, `{}`, or no `url` and no `name`) are skipped. The step fails,
  and uploads nothing, when the collection is empty, when no record has a file, when the records
  have no such property, or when a value is not a file with a `url`.
- **A file that is not a PDF** (no `%PDF-` in its first 1024 bytes), a damaged PDF, a PDF with no
  pages and a PDF that needs a password to open fail the step with the file name and the record's
  position, e.g. `the file "photo.png" of record 2 is not a PDF file — remove it from the
  collection or replace it with a PDF`. A PDF with only an owner password (printing or copying
  restricted, opens without a password) should be merged, without its restrictions: `lopdf`
  decrypts it while loading. Not tested.
- **What is kept:** each page with its content, fonts, images, annotations and links. Page
  attributes a page inherits from its page tree (resources, page size, crop box, rotation) are
  copied onto the page, so they survive. A page without any page size gets A4.
- **Form fields** stay editable after the merge (tested on a canvas with an AcroForm made with
  reportlab: a text field, a checkbox, a dropdown and radio buttons).
- **Layers** (optional content): the layers of every file are listed in the merged PDF, and a
  layer that is off when a file opens (in its `OFF` list, or not in `ON` with `BaseState OFF`) is
  off in the merged PDF too, so a hidden watermark or note stays hidden. Other parts of a file's
  layer settings (`ON` lists, locked layers, alternative configurations, automatic states for
  printing) are not carried over.
- **What is not kept:** the parts of a PDF that belong to the whole document: bookmarks
  (outlines), named destinations, accessibility tags (the merged PDF is not a tagged PDF,
  even when every file was), document metadata (title, author, language) and attachments.
- **Version:** the highest PDF version of the merged files, from each file's header or, when it is
  higher, its catalog's `/Version`. At least 1.5: `lopdf` writes a cross-reference stream.
- **Downloads** go over `wasi:http`, one file at a time, as in the ZIP step. Up to 5 redirects are
  followed (`wasi:http` does not follow them itself); any other status than 2xx fails the step.
  A failed download names the file and the record, e.g. `the file "a.pdf" of record 3:
  downloading "https://.../a.pdf" failed with HTTP status 404 ...`. Messages show the URL from the
  record without its query string (its signature). The scheme may be in any case (`HTTPS://`).
  Any `http(s)` URL in a record is fetched.
- **Limits:** 64 MiB of downloads per run (all files together) and 1000 files: the step's own
  guards, not measured platform limits. The merged PDF can be at most the maximum file size of
  "Property to save file into" (a setting on the property in the data model); a larger one fails
  with both sizes in the message. The default maximum is 25 MB: raise it on the property in the
  data model for larger merges. It can also be raised on application level in the Synapse
  Control Panel, up to 1024 MB.
- **Tested sizes** (on a canvas, 2026-12-02): 3 PDFs (2 image PDFs of 20 MB and one of 3.4 MB
  with 5,000 pages) gave 5,027 pages, 42.4 MB, in 3 seconds; those 3 plus 4 more (a plain PDF, a
  form, an 11 MB image PDF) gave 5,041 pages, 53.8 MB, in 5 seconds. The 42.4 MB merge failed
  until the target property's maximum file size was raised from 25 MB to 50 MB (55 MB for the
  second). Tested up to 53.8 MB / 5,041 pages.
- **Memory:** the current download, the merged objects so far (stream contents stay compressed),
  then the written PDF and its base64 copy for the upload. Not measured.

## Not tested yet

- PDFs from other generators than macOS and `lopdf`: the classic PDF generator, scanners and Word
  (a tagged, bookmarked Word-style file was not run).
- PDFs with layers.
- PDFs with only an owner password.

## Building and testing

```sh
cargo +1.94 build --release --target wasm32-wasip2 -p pdf-merge
cargo +1.94 test -p pdf-merge
```

The component tests (`tests/mod.rs`) run the built `.wasm`, so build it first. Merging uses
[`lopdf`](https://crates.io/crates/lopdf) 0.47 without its default features (`rayon` threads and
the system clock), which builds for `wasm32-wasip2`.
