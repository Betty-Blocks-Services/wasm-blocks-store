//! Merges PDF documents into one, page by page, with `lopdf`. Each document's objects are
//! renumbered after the ones already merged and its pages are hung under one new page tree; its
//! own catalog and page tree are dropped. The optional content (layer) settings of the catalogs
//! are merged into the new catalog, so a layer that is hidden in a source stays hidden. Other
//! document-level parts (outlines, form field definitions, named destinations, accessibility tags,
//! metadata) are not carried over; page content, annotations and links are.

use std::collections::HashSet;

use lopdf::{Dictionary, Document, Error, Object, ObjectId, dictionary};

/// The page attributes a page can inherit from its parent page tree nodes (PDF 1.7, 7.7.3.4).
/// They are copied onto the page itself before its parent is replaced, or the page would lose its
/// fonts and images (`Resources`) or its size.
const INHERITED: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];

/// The page size used when a page and its parents have no `MediaBox` (required by the PDF
/// specification, but readers accept its absence): A4, in points.
const DEFAULT_MEDIA_BOX: [i64; 4] = [0, 0, 595, 842];

/// How far into a file the `%PDF-` header may start. Readers accept some bytes before it.
const HEADER_WINDOW: usize = 1024;

pub struct Merger {
    document: Document,
    pages_id: ObjectId,
    kids: Vec<Object>,
    /// The highest PDF version of the merged documents, as (major, minor).
    version: (u32, u32),
    /// The optional content groups (layers) of the merged documents.
    layers: Vec<Object>,
    /// The layers that are off when the merged PDF is opened.
    layers_off: Vec<Object>,
}

/// The layers of a document's catalog (`/OCProperties`, PDF 1.7, 8.11.4): all its groups, and the
/// ones its default configuration turns off. With `/BaseState /OFF`, every group that is not in
/// `/ON` is off. References are returned as stored, so they follow a renumbering done before.
fn layers(document: &Document) -> (Vec<Object>, Vec<Object>) {
    fn dictionary<'a>(document: &'a Document, object: &'a Object) -> Option<&'a Dictionary> {
        document
            .dereference(object)
            .ok()
            .and_then(|(_, object)| object.as_dict().ok())
    }
    let array = |dictionary: &Dictionary, key: &[u8]| -> Vec<Object> {
        dictionary
            .get(key)
            .ok()
            .and_then(|object| document.dereference(object).ok())
            .and_then(|(_, object)| object.as_array().ok())
            .cloned()
            .unwrap_or_default()
    };
    let Some(properties) = document
        .catalog()
        .ok()
        .and_then(|catalog| catalog.get(b"OCProperties").ok())
        .and_then(|object| dictionary(document, object))
    else {
        return (Vec::new(), Vec::new());
    };
    let groups = array(properties, b"OCGs");
    let Some(default) = properties
        .get(b"D")
        .ok()
        .and_then(|object| dictionary(document, object))
    else {
        return (groups, Vec::new());
    };
    let off = match default.get(b"BaseState").and_then(Object::as_name) {
        Ok(b"OFF") => {
            let on = array(default, b"ON");
            groups
                .iter()
                .filter(|group| !on.contains(group))
                .cloned()
                .collect()
        }
        _ => array(default, b"OFF"),
    };
    (groups, off)
}

/// The value of `key` on the page or the nearest of its parents that has it, as stored (a
/// reference stays a reference).
fn inherited(document: &Document, page_id: ObjectId, key: &[u8]) -> Option<Object> {
    let mut current = page_id;
    let mut visited = HashSet::new();
    while visited.insert(current) {
        let node = document.get_dictionary(current).ok()?;
        if let Ok(value) = node.get(key)
            && !matches!(document.dereference(value), Ok((_, Object::Null)) | Err(_))
        {
            return Some(value.clone());
        }
        current = node.get(b"Parent").and_then(Object::as_reference).ok()?;
    }
    None
}

fn parse_version(version: &str) -> (u32, u32) {
    let version = version.trim();
    let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
    (major.parse().unwrap_or(1), minor.parse().unwrap_or(0))
}

/// The PDF version of a document: the one in its header, or the catalog's `/Version` when that is
/// higher (PDF 1.4 and later can raise the version there, e.g. after an incremental update).
fn document_version(document: &Document) -> (u32, u32) {
    let header = parse_version(&document.version);
    let catalog = document
        .catalog()
        .ok()
        .and_then(|catalog| catalog.get(b"Version").ok())
        .and_then(|version| version.as_name().ok())
        .and_then(|version| std::str::from_utf8(version).ok())
        .map(parse_version);
    catalog.map_or(header, |catalog| header.max(catalog))
}

/// Why `bytes` cannot be merged, in words for the person who configured the step.
fn load(bytes: &[u8]) -> Result<Document, String> {
    let window = &bytes[..bytes.len().min(HEADER_WINDOW)];
    if !window.windows(5).any(|part| part == b"%PDF-") {
        return Err(String::from("is not a PDF file"));
    }
    let document = Document::load_mem(bytes).map_err(|error| match error {
        Error::InvalidPassword | Error::Decryption(_) => String::from(
            "is protected with a password; only PDFs that open without one can be merged",
        ),
        other => format!("could not be read as a PDF ({other}); the file may be damaged"),
    })?;
    // A PDF with only an owner password (restrictions, no password to open it) is decrypted while
    // loading; one that is still encrypted needs a password to open.
    if document.is_encrypted() {
        return Err(String::from(
            "is protected with a password; only PDFs that open without one can be merged",
        ));
    }
    Ok(document)
}

impl Merger {
    pub fn new() -> Self {
        let mut document = Document::with_version("1.4");
        let pages_id = document.new_object_id();
        Self {
            document,
            pages_id,
            kids: Vec::new(),
            version: (1, 4),
            layers: Vec::new(),
            layers_off: Vec::new(),
        }
    }

    /// Adds the pages of the PDF in `bytes` after the pages merged so far, and returns how many it
    /// added. On an error the merge so far is unchanged, and the message completes a sentence that
    /// starts with the file's name ("... is not a PDF file").
    pub fn add(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let mut source = load(bytes)?;
        let page_ids: Vec<ObjectId> = source.get_pages().into_values().collect();
        if page_ids.is_empty() {
            return Err(String::from("has no pages"));
        }
        for &page_id in &page_ids {
            let mut page = source
                .get_dictionary(page_id)
                .map_err(|error| format!("has a page that cannot be read ({error})"))?
                .clone();
            for key in INHERITED {
                if let Some(value) = inherited(&source, page_id, key) {
                    page.set(key, value);
                }
            }
            if !page.has(b"MediaBox") {
                page.set(
                    "MediaBox",
                    DEFAULT_MEDIA_BOX
                        .iter()
                        .map(|&n| Object::Integer(n))
                        .collect::<Vec<_>>(),
                );
            }
            source.objects.insert(page_id, Object::Dictionary(page));
        }

        // Renumber after everything merged so far, so no two objects share a number. References
        // inside the document (also the copied inherited values) follow.
        source.renumber_objects_with(self.document.max_id + 1);
        let page_ids: Vec<ObjectId> = source.get_pages().into_values().collect();
        for &page_id in &page_ids {
            if let Ok(page) = source.get_dictionary_mut(page_id) {
                page.set("Parent", self.pages_id);
            }
        }
        self.version = self.version.max(document_version(&source));
        let (layers, layers_off) = layers(&source);
        self.layers.extend(layers);
        self.layers_off.extend(layers_off);
        self.document.max_id = self.document.max_id.max(source.max_id);
        // The source's own catalog and page tree come along, but nothing points to them any more:
        // `finish` prunes them with everything else that is no longer referenced.
        self.document.objects.extend(source.objects);
        let added = page_ids.len();
        self.kids
            .extend(page_ids.into_iter().map(Object::Reference));
        Ok(added)
    }

    /// The merged PDF.
    pub fn finish(mut self) -> Result<Vec<u8>, String> {
        let count = self.kids.len() as i64;
        self.document.objects.insert(
            self.pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => self.kids,
                "Count" => count,
            }),
        );
        let mut catalog = dictionary! {
            "Type" => "Catalog",
            "Pages" => self.pages_id,
        };
        if !self.layers.is_empty() {
            catalog.set(
                "OCProperties",
                dictionary! {
                    "OCGs" => self.layers.clone(),
                    "D" => dictionary! {
                        "Order" => self.layers,
                        "OFF" => self.layers_off,
                    },
                },
            );
        }
        let catalog_id = self.document.add_object(catalog);
        self.document.trailer = Dictionary::new();
        self.document.trailer.set("Root", catalog_id);
        self.document.version = format!("{}.{}", self.version.0, self.version.1);
        self.document.prune_objects();
        let mut bytes = Vec::new();
        self.document
            .save_to(&mut bytes)
            .map_err(|error| format!("writing the merged PDF failed: {error}"))?;
        Ok(bytes)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use lopdf::Stream;
    use lopdf::content::{Content, Operation};

    /// A PDF with one page per text in `texts`. With `inherit`, the font and the page size are set
    /// on the page tree, not on the pages, so the pages only have them by inheritance.
    pub fn pdf(texts: &[&str], inherit: bool) -> Vec<u8> {
        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let font_id = document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Courier",
        });
        let resources_id = document.add_object(dictionary! {
            "Font" => dictionary! { "F1" => font_id },
        });
        let media_box: Object = vec![0.into(), 0.into(), 300.into(), 400.into()].into();
        let mut kids = Vec::new();
        for text in texts {
            let content = Content {
                operations: vec![
                    Operation::new("BT", vec![]),
                    Operation::new("Tf", vec!["F1".into(), 24.into()]),
                    Operation::new("Td", vec![50.into(), 200.into()]),
                    Operation::new("Tj", vec![Object::string_literal(*text)]),
                    Operation::new("ET", vec![]),
                ],
            };
            let content_id =
                document.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
            let mut page = dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "Contents" => content_id,
            };
            if !inherit {
                page.set("Resources", resources_id);
                page.set("MediaBox", media_box.clone());
            }
            kids.push(Object::Reference(document.add_object(page)));
        }
        let mut pages = dictionary! {
            "Type" => "Pages",
            "Count" => kids.len() as i64,
            "Kids" => kids,
        };
        if inherit {
            pages.set("Resources", resources_id);
            pages.set("MediaBox", media_box);
        }
        document.objects.insert(pages_id, Object::Dictionary(pages));
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    /// The text on each page of `bytes`, in page order.
    pub fn page_texts(bytes: &[u8]) -> Vec<String> {
        let document = Document::load_mem(bytes).unwrap();
        let count = document.get_pages().len() as u32;
        (1..=count)
            .map(|number| document.extract_text(&[number]).unwrap().trim().to_string())
            .collect()
    }

    #[test]
    fn pages_are_merged_in_order() {
        let mut merger = Merger::new();
        assert_eq!(merger.add(&pdf(&["one", "two"], false)), Ok(2));
        assert_eq!(merger.add(&pdf(&["three"], false)), Ok(1));
        assert_eq!(merger.add(&pdf(&["four", "five"], false)), Ok(2));
        let merged = merger.finish().unwrap();
        assert_eq!(page_texts(&merged), ["one", "two", "three", "four", "five"]);
    }

    #[test]
    fn inherited_fonts_and_page_size_are_kept() {
        let mut merger = Merger::new();
        merger.add(&pdf(&["a"], true)).unwrap();
        merger.add(&pdf(&["b"], false)).unwrap();
        let merged = merger.finish().unwrap();
        let document = Document::load_mem(&merged).unwrap();
        for page_id in document.get_pages().into_values() {
            let page = document.get_dictionary(page_id).unwrap();
            let (_, resources) = document
                .dereference(page.get(b"Resources").unwrap())
                .unwrap();
            assert!(resources.as_dict().unwrap().has(b"Font"));
            let media_box = page.get(b"MediaBox").unwrap().as_array().unwrap();
            assert_eq!(media_box[2].as_i64().unwrap(), 300);
        }
        assert_eq!(page_texts(&merged), ["a", "b"]);
    }

    #[test]
    fn the_old_page_trees_and_catalogs_are_dropped() {
        let mut merger = Merger::new();
        merger.add(&pdf(&["a"], true)).unwrap();
        merger.add(&pdf(&["b"], true)).unwrap();
        let merged = merger.finish().unwrap();
        let document = Document::load_mem(&merged).unwrap();
        let count = |kind: &[u8]| {
            document
                .objects
                .values()
                .filter(|object| {
                    object
                        .as_dict()
                        .ok()
                        .and_then(|dict| dict.get(b"Type").ok())
                        .and_then(|kind| kind.as_name().ok())
                        == Some(kind)
                })
                .count()
        };
        assert_eq!(count(b"Catalog"), 1);
        assert_eq!(count(b"Pages"), 1);
        assert_eq!(count(b"Page"), 2);
        // One font object per source document, still referenced after renumbering.
        assert_eq!(count(b"Font"), 2);
    }

    #[test]
    fn a_file_that_is_not_a_pdf_is_refused() {
        let mut merger = Merger::new();
        assert_eq!(
            merger.add(b"PK\x03\x04 a zip file"),
            Err(String::from("is not a PDF file"))
        );
        assert_eq!(merger.add(b""), Err(String::from("is not a PDF file")));
    }

    #[test]
    fn a_damaged_pdf_is_refused() {
        let mut merger = Merger::new();
        let error = merger
            .add(b"%PDF-1.4\nthis is not really a pdf")
            .unwrap_err();
        assert!(
            error.starts_with("could not be read as a PDF"),
            "error was: {error}"
        );
    }

    #[test]
    fn a_pdf_without_pages_is_refused() {
        let mut merger = Merger::new();
        assert_eq!(
            merger.add(&pdf(&[], false)),
            Err(String::from("has no pages"))
        );
    }

    /// `bytes` with a change to its document: the closure gets the loaded document.
    fn changed(bytes: &[u8], change: impl FnOnce(&mut Document)) -> Vec<u8> {
        let mut document = Document::load_mem(bytes).unwrap();
        change(&mut document);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    /// A one-page PDF with layers named `names`; `default` is its default configuration, with the
    /// groups' references put in for the names in its `ON` and `OFF` arrays.
    fn pdf_with_layers(
        names: &[&str],
        base_state: Option<&str>,
        on: &[&str],
        off: &[&str],
    ) -> Vec<u8> {
        changed(&pdf(&["layered"], false), |document| {
            let groups: Vec<(&str, ObjectId)> = names
                .iter()
                .map(|name| {
                    let id = document.add_object(dictionary! {
                        "Type" => "OCG",
                        "Name" => Object::string_literal(*name),
                    });
                    (*name, id)
                })
                .collect();
            let refs = |wanted: &[&str]| -> Vec<Object> {
                groups
                    .iter()
                    .filter(|(name, _)| wanted.contains(name))
                    .map(|(_, id)| Object::Reference(*id))
                    .collect()
            };
            let mut default = dictionary! { "ON" => refs(on), "OFF" => refs(off) };
            if let Some(state) = base_state {
                default.set("BaseState", Object::Name(state.as_bytes().to_vec()));
            }
            let properties = dictionary! { "OCGs" => refs(names), "D" => default };
            document
                .catalog_mut()
                .unwrap()
                .set("OCProperties", properties);
        })
    }

    /// The names of the merged PDF's layers, and of the ones that are off.
    fn merged_layers(bytes: &[u8]) -> (Vec<String>, Vec<String>) {
        let document = Document::load_mem(bytes).unwrap();
        let properties = document
            .catalog()
            .unwrap()
            .get(b"OCProperties")
            .unwrap()
            .as_dict()
            .unwrap();
        let names = |array: &Object| -> Vec<String> {
            array
                .as_array()
                .unwrap()
                .iter()
                .map(|group| {
                    let group = document
                        .get_dictionary(group.as_reference().unwrap())
                        .unwrap();
                    String::from_utf8(group.get(b"Name").unwrap().as_str().unwrap().to_vec())
                        .unwrap()
                })
                .collect()
        };
        let default = properties.get(b"D").unwrap().as_dict().unwrap();
        (
            names(properties.get(b"OCGs").unwrap()),
            names(default.get(b"OFF").unwrap()),
        )
    }

    #[test]
    fn hidden_layers_stay_hidden() {
        let mut merger = Merger::new();
        merger
            .add(&pdf_with_layers(&["text", "draft"], None, &[], &["draft"]))
            .unwrap();
        merger.add(&pdf(&["plain"], false)).unwrap();
        // With BaseState OFF, every layer not in ON is off.
        merger
            .add(&pdf_with_layers(
                &["visible", "notes"],
                Some("OFF"),
                &["visible"],
                &[],
            ))
            .unwrap();
        let merged = merger.finish().unwrap();
        assert_eq!(
            merged_layers(&merged),
            (
                vec![
                    "text".into(),
                    "draft".into(),
                    "visible".into(),
                    "notes".into()
                ],
                vec!["draft".into(), "notes".into()]
            )
        );
        assert_eq!(page_texts(&merged), ["layered", "plain", "layered"]);
    }

    #[test]
    fn without_layers_there_are_no_layer_settings() {
        let mut merger = Merger::new();
        merger.add(&pdf(&["a"], false)).unwrap();
        let merged = merger.finish().unwrap();
        let document = Document::load_mem(&merged).unwrap();
        assert!(!document.catalog().unwrap().has(b"OCProperties"));
    }

    #[test]
    fn a_version_raised_in_the_catalog_counts() {
        // `lopdf` keeps a document's cross-reference stream when it saves, and writes at least
        // 1.5 with one: so the header is 1.5 here.
        let raised = changed(&pdf(&["a"], false), |document| {
            document
                .catalog_mut()
                .unwrap()
                .set("Version", Object::Name(b"1.7".to_vec()));
        });
        assert!(raised.starts_with(b"%PDF-1.5"));
        let mut merger = Merger::new();
        merger.add(&raised).unwrap();
        assert!(merger.finish().unwrap().starts_with(b"%PDF-1.7"));
    }

    #[test]
    fn the_highest_version_is_kept() {
        assert_eq!(parse_version("1.7"), (1, 7));
        assert_eq!(parse_version("2.0"), (2, 0));
        assert_eq!(parse_version("x"), (1, 0));
        assert_eq!(parse_version(" 2 "), (2, 0));
        let mut merger = Merger::new();
        merger.add(&pdf(&["a"], false)).unwrap();
        let merged = merger.finish().unwrap();
        assert!(merged.starts_with(b"%PDF-1.5"));
    }
}
