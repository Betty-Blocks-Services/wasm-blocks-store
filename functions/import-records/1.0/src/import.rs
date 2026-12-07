//! Turns the rows of the file into records and writes them to the Data API: new records with
//! `createMany<Model>`, existing ones (deduplication) with `upsertMany<Model>` and their `id`.
//!
//! Every value is converted before anything is written, so a value that cannot be converted fails
//! the step without importing anything. The writes themselves are not one transaction: when a
//! write fails, the earlier ones stay.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use crate::format::{self, Format, MatchKind};
use crate::mapping::{self, MappedColumn, Target};
use crate::read::Table;

/// The values looked up, and the records asked for, per request. The Data API accepted at most 200
/// records per request when this step was written (developer learnings log, 2026-10-08); it is
/// reported to accept 5000 now, which takes far fewer requests. When a request with this many
/// fails, it is repeated with [`FALLBACK_PAGE_SIZE`], and so are the lookups after it (as in
/// export-records).
pub const PAGE_SIZE: usize = 5000;
/// The page size after a request with [`PAGE_SIZE`] failed: a `take` the Data API refuses, or a
/// query over the 5 s query timeout.
pub const FALLBACK_PAGE_SIZE: usize = 200;
/// The most records sent in one createMany or upsertMany request. On a canvas (2026-11-30) 50,000
/// creates took 25 s in requests of 500 and 12 s in requests of 10,000; a batch with one invalid
/// record fails as a whole.
pub const WRITE_CHUNK: usize = 10_000;

/// Sends one GraphQL request (query, variables as JSON) and returns the response text.
pub type Request<'a> = &'a mut dyn FnMut(&str, &str) -> Result<String, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UniqueType {
    Text,
    Number,
    Decimal,
    Id,
}

/// Which columns must be in the file (the Column check option).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnCheck {
    Off,
    /// The columns whose key ends in `*`.
    Required,
    /// Every column of the Import mapping and the Update mapping.
    Mapped,
    /// Every mapped column, and no other columns in the file.
    Exact,
}

impl UniqueType {
    /// The type of the Unique property, from its kind (the kinds of the Betty Blocks SDK). `None`
    /// for a kind whose values cannot identify a record (a checkbox, a date, a file, a relation).
    fn of_property(name: &str, kind: &str) -> Option<Self> {
        if mapping::snake_to_camel(name) == "id" {
            return Some(Self::Id);
        }
        match kind.trim().to_uppercase().as_str() {
            "INTEGER" | "SERIAL" | "AUTO_INCREMENT" | "MINUTES" => Some(Self::Number),
            "DECIMAL" | "PRICE" | "FLOAT" => Some(Self::Decimal),
            "STRING" | "TEXT" | "EMAIL" | "EMAIL_ADDRESS" | "URL" | "PHONE_NUMBER" | "IBAN"
            | "ZIPCODE" | "LIST" | "ENUM" => Some(Self::Text),
            _ => None,
        }
    }

    fn match_kind(self) -> MatchKind {
        match self {
            Self::Text => MatchKind::Text,
            Self::Number | Self::Id => MatchKind::Number,
            Self::Decimal => MatchKind::Decimal,
        }
    }
}

#[derive(Debug)]
pub struct Params {
    pub model: String,
    pub import: Vec<MappedColumn>,
    pub update: Vec<MappedColumn>,
    /// Column name -> format.
    pub formats: Vec<(String, Format)>,
    /// camelCase property -> value, set on every record.
    pub defaults: Vec<(String, Value)>,
    /// The column name (as in the Import mapping) and type that identify an existing record.
    pub dedup: Option<(String, UniqueType)>,
    pub column_check: ColumnCheck,
}

/// The options as they arrive, before they are checked.
pub struct Options<'a> {
    pub model: &'a str,
    pub import_mapping: &'a str,
    pub format_mapping: &'a str,
    pub default_mapping: &'a str,
    pub deduplicate: bool,
    /// The property selected in the Unique property option, `None` when none is selected.
    pub unique_property: Option<UniqueProperty<'a>>,
    pub update_mapping: &'a str,
    pub column_check: ColumnCheck,
}

/// Checks the Unique property's path: one property of the Import model. A Property option can give
/// a path through a relation (`company`, `name`); only its last property would then be matched,
/// on the Import model, which is a different property.
pub fn check_unique_path(names: &[&str]) -> Result<(), String> {
    if names.len() > 1 {
        return Err(format!(
            "The Unique property \"{}\" is a property of a relation: select a property of the Import model itself",
            names.join(".")
        ));
    }
    Ok(())
}

/// A property from a Property option: its name and its kind (`STRING`, `INTEGER`, ...).
#[derive(Debug, Clone, Copy)]
pub struct UniqueProperty<'a> {
    pub name: &'a str,
    pub kind: &'a str,
}

impl Params {
    /// Checks every option. Runs before the file is downloaded, so a configuration mistake does
    /// not wait for the download.
    pub fn new(options: Options) -> Result<Self, String> {
        let model = options.model.trim();
        if !mapping::is_name(model) {
            return Err(String::from("Select the model to import the records into"));
        }

        let import = mapping::mapped_columns(
            &mapping::parse_map(options.import_mapping, "The Import mapping")?,
            "the Import mapping",
        )?;
        if import.is_empty() {
            return Err(String::from(
                "The Import mapping is empty: add a column name from the file (key) and a property (value), e.g. First name -> first_name",
            ));
        }
        let update = mapping::mapped_columns(
            &mapping::parse_map(options.update_mapping, "The Update mapping")?,
            "the Update mapping",
        )?;
        let defaults = mapping::default_values(&mapping::parse_map(
            options.default_mapping,
            "The Default mapping",
        )?)?;

        let mut formats = Vec::new();
        for (key, spec) in mapping::parse_map(options.format_mapping, "The Format mapping")? {
            let column = mapping::column_name(&key);
            if column.is_empty() && spec.as_str().is_none_or(|s| s.trim().is_empty()) {
                continue;
            }
            let known = import.iter().chain(&update).any(|c| c.column == column);
            if !known {
                return Err(format!(
                    "The column \"{column}\" in the Format mapping is not in the Import mapping or the Update mapping: use the same column name"
                ));
            }
            formats.push((column.to_string(), format::parse(column, &spec)?));
        }

        let dedup = if options.deduplicate {
            let property = options
                .unique_property
                .filter(|property| !property.name.trim().is_empty())
                .ok_or(
                    "Deduplicate records is on: select the Unique property that identifies a record",
                )?;
            let name = property.name.trim();
            let kind = UniqueType::of_property(name, property.kind).ok_or_else(|| {
                format!(
                    "The Unique property \"{name}\" is a {} property, which cannot identify a record: select a text, number or decimal property",
                    property.kind.to_lowercase().replace('_', " ")
                )
            })?;
            // The option gives the property's name as the Data API has it, or as the database
            // has it: both are camelCase here, as the Import mapping's properties are.
            let camel = mapping::snake_to_camel(name);
            // `mapped_columns` allows one column per property, so there is at most one.
            let column = import
                .iter()
                .find(|c| matches!(&c.target, Target::Property(p) if *p == camel))
                .ok_or_else(|| {
                    format!(
                        "The Unique property \"{name}\" is not in the Import mapping: map the column of the file that holds it to {name}"
                    )
                })?;
            Some((column.column.clone(), kind))
        } else {
            None
        };

        Ok(Self {
            model: model.to_string(),
            import,
            update,
            formats,
            defaults,
            dedup,
            column_check: options.column_check,
        })
    }

    /// The mapped columns the import reads. The Update mapping is only read with deduplication
    /// on, so without it its columns are not checked, converted or looked up.
    fn used_columns(&self) -> impl Iterator<Item = &MappedColumn> {
        let update: &[MappedColumn] = if self.dedup.is_some() {
            &self.update
        } else {
            &[]
        };
        self.import.iter().chain(update)
    }

    fn format_of(&self, column: &str) -> Option<&Format> {
        self.formats
            .iter()
            .find(|(name, _)| name == column)
            .map(|(_, format)| format)
    }

    fn match_kind_of(&self, column: &str) -> MatchKind {
        match self.format_of(column) {
            Some(Format::Number) => MatchKind::Number,
            Some(Format::Decimal) => MatchKind::Decimal,
            _ => MatchKind::Text,
        }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    pub created: usize,
    pub updated: usize,
    /// Rows left out because their unique column was empty (deduplication only).
    pub skipped: usize,
    /// Rows whose unique value an earlier row of the file already has: merged into that row's
    /// record instead of creating or updating it a second time (deduplication only).
    pub merged: usize,
    pub unique_column: String,
    /// Relation values for which no related record was found.
    pub unmatched: usize,
}

impl Summary {
    pub fn text(&self) -> String {
        let mut text = format!(
            "Records created: {}, records updated: {}",
            self.created, self.updated
        );
        if self.skipped > 0 {
            text += &format!(
                "; rows skipped because \"{}\" is empty: {}",
                self.unique_column, self.skipped
            );
        }
        if self.merged > 0 {
            text += &format!(
                "; rows merged into an earlier row with the same \"{}\": {}",
                self.unique_column, self.merged
            );
        }
        if self.unmatched > 0 {
            text += &format!(
                "; relation values without a matching record: {}",
                self.unmatched
            );
        }
        text
    }
}

/// What `run` did.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Imported(Summary),
    /// The columns of the file did not pass the Column check: nothing was imported. The message is
    /// written for the user of the app, so a builder can show it as it is.
    ColumnMismatch(String),
}

/// The message for the user when the file's columns do not pass the Column check, or `None` when
/// they do (always `None` with the check off).
pub fn check_columns(table: &Table, params: &Params) -> Option<String> {
    if params.column_check == ColumnCheck::Off {
        return None;
    }
    let used: Vec<&MappedColumn> = params.used_columns().collect();
    let in_file = |column: &str| column_index(table, column).is_some();
    let unique_column = params.dedup.as_ref().map(|(column, _)| column.as_str());
    // Without any Import mapping column in the file nothing can be imported (often the wrong
    // delimiter), so then every column of the Import mapping is reported, required or not.
    let none_in_file = params.import.iter().all(|c| !in_file(&c.column));

    let mut missing: Vec<&str> = Vec::new();
    for column in &used {
        let checked = match params.column_check {
            ColumnCheck::Off => false,
            // The unique column is needed to find existing records, starred or not.
            ColumnCheck::Required => {
                column.required
                    || unique_column == Some(column.column.as_str())
                    || (none_in_file && params.import.iter().any(|c| c.column == column.column))
            }
            ColumnCheck::Mapped | ColumnCheck::Exact => true,
        };
        if checked && !in_file(&column.column) && !missing.contains(&column.column.as_str()) {
            missing.push(&column.column);
        }
    }

    let mut unexpected: Vec<&str> = Vec::new();
    let mut repeated: Vec<&str> = Vec::new();
    if params.column_check == ColumnCheck::Exact {
        // With no mapped column in the file every header would be unexpected: the list of the
        // file's columns below says the same once.
        if !none_in_file {
            for header in &table.headers {
                let mapped = used
                    .iter()
                    .any(|c| mapping::column_name(header) == c.column);
                if !header.is_empty() && !mapped && !unexpected.contains(&header.as_str()) {
                    unexpected.push(header);
                }
            }
        }
        // Only one of two headers for a column is read (see `column_index`), so the other one
        // would be dropped without a word ("Name" twice, or "Name" and "Name*").
        for column in &used {
            let count = table
                .headers
                .iter()
                .filter(|header| mapping::column_name(header) == column.column)
                .count();
            if count > 1 && !repeated.contains(&column.column.as_str()) {
                repeated.push(&column.column);
            }
        }
    }

    if missing.is_empty() && unexpected.is_empty() && repeated.is_empty() {
        return None;
    }
    let mut message = String::from("The columns of the file are not as expected.");
    if !missing.is_empty() {
        message += &format!(" Missing columns: {}.", missing.join(", "));
    }
    if !unexpected.is_empty() {
        message += &format!(" Columns that are not expected: {}.", unexpected.join(", "));
    }
    if !repeated.is_empty() {
        message += &format!(
            " Columns that appear more than once: {}.",
            repeated.join(", ")
        );
    }
    if none_in_file {
        message += &format!(" The file has the columns: {}.", file_columns(table));
    }
    message += " Nothing was imported.";
    Some(message)
}

/// The header that names a mapped column. A header is read like a mapping key
/// (`mapping::column_name`), so `Email`, `Email*` and `Email *` all name the column `Email`. A
/// header that is exactly the column name wins (a starred template column next to it is ignored);
/// otherwise the first one that names it.
fn column_index(table: &Table, column: &str) -> Option<usize> {
    let headers = &table.headers;
    headers
        .iter()
        .position(|header| header == column)
        .or_else(|| {
            headers
                .iter()
                .position(|header| mapping::column_name(header) == column)
        })
}

/// The file's column names for a message, without the empty headers of a trailing delimiter.
fn file_columns(table: &Table) -> String {
    let names: Vec<&str> = table
        .headers
        .iter()
        .map(String::as_str)
        .filter(|header| !header.is_empty())
        .collect();
    names.join(", ")
}

/// The values of one row, by column name. A column that is not in the file has no entry.
type RowValues = HashMap<String, Value>;

/// Checks the columns, then imports the rows. A column mismatch is not an error: it is returned
/// as `Outcome::ColumnMismatch`, so the step does not fail and the builder can show the message.
pub fn run(table: &Table, params: &Params, request: Request) -> Result<Outcome, String> {
    if let Some(message) = check_columns(table, params) {
        return Ok(Outcome::ColumnMismatch(message));
    }
    import(table, params, request).map(Outcome::Imported)
}

fn import(table: &Table, params: &Params, request: Request) -> Result<Summary, String> {
    let index_of = |column: &str| column_index(table, column);
    let all_columns: Vec<&MappedColumn> = params.used_columns().collect();
    if params.import.iter().all(|c| index_of(&c.column).is_none()) {
        // The Delimiter only applies to a CSV file.
        let check = if table.excel {
            "Check the column names"
        } else {
            "Check the column names and the Delimiter"
        };
        return Err(format!(
            "None of the columns of the Import mapping are in the file. The file has the columns: {}. {check}",
            file_columns(table)
        ));
    }
    if let Some((column, _)) = &params.dedup
        && index_of(column).is_none()
    {
        return Err(format!(
            "The column \"{column}\" of the Unique property is not in the file. Nothing was imported"
        ));
    }

    // Every value is converted first: a bad value fails the step before anything is written.
    let mut columns: Vec<(&str, usize)> = Vec::new();
    for column in &all_columns {
        if let Some(index) = index_of(&column.column)
            && !columns.iter().any(|(name, _)| *name == column.column)
        {
            columns.push((&column.column, index));
        }
    }
    let mut rows: Vec<(usize, RowValues)> = Vec::with_capacity(table.rows.len());
    for row in &table.rows {
        let mut values = RowValues::new();
        for (name, index) in &columns {
            let cell = row.cells.get(*index).unwrap_or(&crate::read::Cell::Empty);
            let mut value = format::convert_in(cell, params.format_of(name), table.excel_1904)
                .map_err(|error| {
                    format!(
                        "Row {}, column \"{name}\": {error}. Nothing was imported",
                        row.number
                    )
                })?;
            // The unique value is matched without the spaces around it, so it is stored that way:
            // `ann@x.nl ` would otherwise not be found by the next import.
            if params
                .dedup
                .as_ref()
                .is_some_and(|(column, _)| column == name)
                && let Value::String(text) = &mut value
                && text.trim().len() != text.len()
            {
                *text = text.trim().to_string();
            }
            values.insert(name.to_string(), value);
        }
        rows.push((row.number, values));
    }

    let mut page_size = PAGE_SIZE;
    let lookups = look_up_relations(params, &rows, request, &mut page_size)?;

    let mut summary = Summary::default();
    let mut creates: Vec<(usize, Map<String, Value>)> = Vec::new();
    let mut updates: Vec<(usize, Map<String, Value>)> = Vec::new();

    // A new unique value -> the index of its record in `creates`.
    let mut created_keys: HashMap<String, usize> = HashMap::new();
    // An existing unique value -> the index of its record in `updates`.
    let mut updated_keys: HashMap<String, usize> = HashMap::new();
    let update_mapping = if params.update.is_empty() {
        &params.import
    } else {
        &params.update
    };

    let existing = match &params.dedup {
        Some((column, kind)) => {
            summary.unique_column = column.clone();
            Some(look_up_existing(
                params,
                column,
                *kind,
                &rows,
                request,
                &mut page_size,
            )?)
        }
        None => None,
    };

    for (number, values) in &rows {
        let build = |mapping: &[MappedColumn], unmatched: &mut usize| {
            let mut record = Map::new();
            for (key, value) in &params.defaults {
                record.insert(key.clone(), value.clone());
            }
            for column in mapping {
                let Some(value) = values.get(&column.column) else {
                    continue;
                };
                match &column.target {
                    Target::Property(property) => {
                        record.insert(property.clone(), value.clone());
                    }
                    Target::Relation {
                        field,
                        model,
                        property,
                    } => {
                        let id = format::match_key(value, params.match_kind_of(&column.column))
                            .and_then(|key| {
                                lookups.get(&(model.clone(), property.clone()))?.get(&key)
                            });
                        match id {
                            Some(id) => record.insert(field.clone(), id.clone()),
                            None => {
                                if !value.is_null() {
                                    *unmatched += 1;
                                }
                                // As in the ActionsJS step: no related record is an empty object.
                                record.insert(field.clone(), json!({}))
                            }
                        };
                    }
                }
            }
            record
        };

        let Some((existing, (column, kind))) = existing.as_ref().zip(params.dedup.as_ref()) else {
            creates.push((*number, build(&params.import, &mut summary.unmatched)));
            continue;
        };
        let key =
            unique_key(values.get(column).unwrap_or(&Value::Null), *kind).map_err(|error| {
                format!("Row {number}, column \"{column}\": {error}. Nothing was imported")
            })?;
        let Some(key) = key else {
            summary.skipped += 1;
            continue;
        };
        match (existing.get(&key), created_keys.get(&key)) {
            // An earlier row updates the same record: one upsert per record, with this row's
            // values on top, as if the rows were imported one by one. Two inputs with the same id
            // in one upsertMany are not known to be applied in order.
            (Some(_), _) if updated_keys.contains_key(&key) => {
                let mut record = build(update_mapping, &mut summary.unmatched);
                record.remove("id");
                updates[updated_keys[&key]].1.extend(record);
                summary.merged += 1;
            }
            (Some(id), _) => {
                let mut record = build(update_mapping, &mut summary.unmatched);
                record.insert(String::from("id"), id.clone());
                updated_keys.insert(key, updates.len());
                updates.push((*number, record));
            }
            // The value is new, but an earlier row creates it: this row updates that record, as
            // it would if the rows were imported one by one. Without an id to update yet, its
            // values are put on top of the record that is created.
            (None, Some(&index)) => {
                let record = build(update_mapping, &mut summary.unmatched);
                creates[index].1.extend(record);
                summary.merged += 1;
            }
            (None, None) => {
                created_keys.insert(key, creates.len());
                creates.push((*number, build(&params.import, &mut summary.unmatched)));
            }
        }
    }

    // createMany does not accept an id.
    for (_, record) in &mut creates {
        record.remove("id");
    }

    let model = &params.model;
    write(
        request,
        &format!("createMany{model}"),
        &creates,
        &mut summary,
        true,
    )?;
    write(
        request,
        &format!("upsertMany{model}"),
        &updates,
        &mut summary,
        false,
    )?;
    Ok(summary)
}

/// The value of the unique column as a key, typed by the Unique property's type. `None` for an empty
/// value (the row is skipped).
fn unique_key(value: &Value, kind: UniqueType) -> Result<Option<String>, String> {
    let key = match value {
        Value::Null => return Ok(None),
        Value::String(text) if text.trim().is_empty() => return Ok(None),
        _ => format::match_key(value, kind.match_kind()),
    };
    if matches!(kind, UniqueType::Number | UniqueType::Id)
        && let Some(key) = &key
        && key.parse::<i64>().is_err()
    {
        return Err(format!(
            "\"{key}\" is not a whole number, but the Unique property is {}",
            if kind == UniqueType::Id {
                "the id"
            } else {
                "a number"
            }
        ));
    }
    if kind == UniqueType::Decimal
        && let Some(key) = &key
        && key.parse::<f64>().is_err()
    {
        return Err(format!(
            "\"{key}\" is not a decimal number, but the Unique property is a decimal"
        ));
    }
    Ok(key)
}

/// The value sent in a filter for a key: a number for Number and Id, text otherwise.
fn filter_value(key: &str, kind: MatchKind, original: &Value) -> Value {
    match kind {
        MatchKind::Number => key.parse::<i64>().map_or(original.clone(), Value::from),
        MatchKind::Decimal => match original {
            Value::Number(_) => original.clone(),
            _ => Value::String(key.to_string()),
        },
        // The key: the text without the spaces around it.
        MatchKind::Text => Value::String(key.to_string()),
    }
}

type Lookups = HashMap<(String, String), HashMap<String, Value>>;

fn look_up_relations(
    params: &Params,
    rows: &[(usize, RowValues)],
    request: Request,
    page_size: &mut usize,
) -> Result<Lookups, String> {
    let mut lookups = Lookups::new();
    let mut done: Vec<(String, String)> = Vec::new();
    for column in params.used_columns() {
        let Target::Relation {
            model, property, ..
        } = &column.target
        else {
            continue;
        };
        let kind = params.match_kind_of(&column.column);
        let mut values: Vec<(String, Value)> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (_, row) in rows {
            let Some(value) = row.get(&column.column) else {
                continue;
            };
            if let Some(key) = format::match_key(value, kind)
                && seen.insert(key.clone())
            {
                let filter = filter_value(&key, kind, value);
                values.push((key, filter));
            }
        }
        let pair = (model.clone(), property.clone());
        let found = fetch_matches(request, model, property, kind, &values, page_size)?;
        if done.contains(&pair) {
            lookups.entry(pair).or_default().extend(found);
        } else {
            done.push(pair.clone());
            lookups.insert(pair, found);
        }
    }
    Ok(lookups)
}

fn look_up_existing(
    params: &Params,
    column: &str,
    kind: UniqueType,
    rows: &[(usize, RowValues)],
    request: Request,
    page_size: &mut usize,
) -> Result<HashMap<String, Value>, String> {
    let Some(Target::Property(property)) = params
        .import
        .iter()
        .find(|c| c.column == column)
        .map(|c| &c.target)
    else {
        // `Params::new` only accepts a Unique property mapped from exactly one column.
        return Err(format!(
            "The column \"{column}\" of the Unique property is not mapped to a property of the Import model"
        ));
    };
    let mut values: Vec<(String, Value)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (number, row) in rows {
        let value = row.get(column).unwrap_or(&Value::Null);
        let key = unique_key(value, kind).map_err(|error| {
            format!("Row {number}, column \"{column}\": {error}. Nothing was imported")
        })?;
        if let Some(key) = key
            && seen.insert(key.clone())
        {
            let filter = filter_value(&key, kind.match_kind(), value);
            values.push((key, filter));
        }
    }
    fetch_matches(
        request,
        &params.model,
        property,
        kind.match_kind(),
        &values,
        page_size,
    )
}

/// The id of the record of `model` whose `property` has each value, keyed by `match_key`. When
/// several records have the same value, the first one returned wins. Asks for `page_size` values
/// and records per request, and lowers it to [`FALLBACK_PAGE_SIZE`] for good when such a request
/// fails.
fn fetch_matches(
    request: Request,
    model: &str,
    property: &str,
    kind: MatchKind,
    values: &[(String, Value)],
    page_size: &mut usize,
) -> Result<HashMap<String, Value>, String> {
    let mut matches = HashMap::new();
    let mut start = 0;
    while start < values.len() {
        let size = *page_size;
        let chunk = &values[start..values.len().min(start + size)];
        match fetch_chunk(request, model, property, kind, chunk, size, &mut matches) {
            Ok(()) => start += chunk.len(),
            // The chunk is asked again in smaller pages; what it found so far is the same again.
            Err(_) if size > FALLBACK_PAGE_SIZE => *page_size = FALLBACK_PAGE_SIZE,
            Err(error) => return Err(error),
        }
    }
    Ok(matches)
}

/// Looks up the records for one chunk of values, `size` records per request.
fn fetch_chunk(
    request: Request,
    model: &str,
    property: &str,
    kind: MatchKind,
    chunk: &[(String, Value)],
    size: usize,
    matches: &mut HashMap<String, Value>,
) -> Result<(), String> {
    let field = format!("all{model}");
    let filters: Vec<Value> = chunk.iter().map(|(_, value)| value.clone()).collect();
    let mut condition = Map::new();
    // As in the ActionsJS step, decimals are matched with `eq` one by one, not with `in`.
    let filter = if kind == MatchKind::Decimal {
        let alternatives: Vec<Value> = filters
            .into_iter()
            .map(|value| {
                let mut single = Map::new();
                single.insert(property.to_string(), json!({ "eq": value }));
                Value::Object(single)
            })
            .collect();
        json!({ "_or": alternatives })
    } else {
        condition.insert(property.to_string(), json!({ "in": filters }));
        Value::Object(condition)
    };
    let variables = json!({ "where": filter }).to_string();

    // Sorted by id: without a sort the order across pages is not guaranteed, and a record could
    // be skipped (and then created again) while another comes back twice.
    let mut skip = 0;
    loop {
        let query = format!(
            "query($where: {model}FilterInput) {{ {field}(where: $where, sort: {{ field: id, order: ASC }}, skip: {skip}, take: {size}) {{ results {{ id {property} }} totalCount }} }}"
        );
        let response = request(&query, &variables).map_err(|error| {
            format!(
                "Looking up {model} records by {property} failed: {}. Nothing was imported",
                host_error_message(&error)
            )
        })?;
        let (records, total) = read_page(&response, &field)
            .map_err(|error| format!("{error}. Nothing was imported"))?;
        let count = records.len();
        for record in records {
            let key = record
                .get(property)
                .and_then(|value| format::match_key(value, kind));
            if let (Some(key), Some(id)) = (key, record.get("id")) {
                matches.entry(key).or_insert_with(|| id.clone());
            }
        }
        skip += count;
        if count == 0 || total.is_none_or(|total| skip as u64 >= total) {
            return Ok(());
        }
    }
}

fn write(
    request: Request,
    mutation: &str,
    records: &[(usize, Map<String, Value>)],
    summary: &mut Summary,
    create: bool,
) -> Result<(), String> {
    let query = format!("mutation {{ {mutation}(input: $input) {{ id }} }}");
    for chunk in records.chunks(WRITE_CHUNK) {
        let input: Vec<&Map<String, Value>> = chunk.iter().map(|(_, record)| record).collect();
        let variables = json!({ "input": input }).to_string();
        let result = request(&query, &variables)
            .map_err(|error| host_error_message(&error))
            .and_then(|response| check_mutation(&response, mutation));
        if let Err(error) = result {
            let first = chunk.first().map_or(0, |(number, _)| *number);
            let last = chunk.last().map_or(0, |(number, _)| *number);
            // The records written before this stay: running the same file again creates them
            // a second time unless deduplication finds them.
            let again = if summary.created > 0 {
                ". These stay: running the import again creates them again unless Deduplicate records is on"
            } else {
                ""
            };
            return Err(format!(
                "{} the records of rows {first} to {last} failed: {error}. Written before this: {} created, {} updated{again}",
                if create { "Creating" } else { "Updating" },
                summary.created,
                summary.updated
            ));
        }
        if create {
            summary.created += chunk.len();
        } else {
            summary.updated += chunk.len();
        }
    }
    Ok(())
}

fn check_mutation(response: &str, mutation: &str) -> Result<(), String> {
    let parsed: Value = serde_json::from_str(response)
        .map_err(|error| format!("the Data API response is not valid JSON: {error}"))?;
    if let Some(messages) = graphql_error_messages(&parsed) {
        return Err(messages);
    }
    match parsed.get("data").and_then(|data| data.get(mutation)) {
        Some(Value::Array(_)) => Ok(()),
        _ => Err(format!("the Data API returned no result for {mutation}")),
    }
}

/// The messages of a GraphQL error envelope (`{"errors": [{"message": ...}]}`), if it is one.
fn graphql_error_messages(response: &Value) -> Option<String> {
    let errors = response.get("errors")?.as_array()?;
    if errors.is_empty() {
        return None;
    }
    let messages: Vec<String> = errors
        .iter()
        .map(|error| match error.get("message").and_then(Value::as_str) {
            Some(message) => message.to_string(),
            None => String::from("The Data API returned an error without a message"),
        })
        .collect();
    Some(messages.join("; "))
}

/// The host reports a backend error as `Err(<the GraphQL error envelope as a JSON string>)`.
fn host_error_message(raw: &str) -> String {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|parsed| graphql_error_messages(&parsed))
        .unwrap_or_else(|| raw.to_string())
}

/// The records of one page and the total count.
fn read_page(response: &str, field: &str) -> Result<(Vec<Value>, Option<u64>), String> {
    let mut parsed: Value = serde_json::from_str(response)
        .map_err(|error| format!("The Data API response is not valid JSON: {error}"))?;
    if let Some(messages) = graphql_error_messages(&parsed) {
        return Err(messages);
    }
    let node = parsed
        .get_mut("data")
        .and_then(|data| data.get_mut(field))
        .filter(|node| node.is_object())
        .ok_or_else(|| {
            format!(
                "The Data API returned no data for `{field}`: check the model and its permissions"
            )
        })?;
    let total = node.get("totalCount").and_then(Value::as_u64);
    match node.get_mut("results").map(Value::take) {
        Some(Value::Array(records)) => Ok((records, total)),
        _ => Err(format!(
            "The Data API returned no results list for `{field}`"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read::{Cell, Row};

    fn table(headers: &[&str], rows: &[&[&str]]) -> Table {
        Table {
            headers: headers.iter().map(|h| h.to_string()).collect(),
            rows: rows
                .iter()
                .enumerate()
                .map(|(index, cells)| Row {
                    number: index + 2,
                    cells: cells
                        .iter()
                        .map(|c| {
                            if c.is_empty() {
                                Cell::Empty
                            } else {
                                Cell::Text(c.to_string())
                            }
                        })
                        .collect(),
                })
                .collect(),
            excel: false,
            excel_1904: false,
        }
    }

    fn options<'a>(import: &'a str) -> Options<'a> {
        Options {
            model: "Person",
            import_mapping: import,
            format_mapping: "",
            default_mapping: "",
            deduplicate: false,
            unique_property: None,
            update_mapping: "",
            column_check: ColumnCheck::Off,
        }
    }

    /// A Data API that answers lookups from `records` (model -> records) and records every
    /// mutation.
    struct Mock {
        records: Vec<(&'static str, Value)>,
        mutations: Vec<(String, Value)>,
        queries: Vec<(String, Value)>,
        fail_mutation: Option<&'static str>,
        /// A larger `take` is refused, as the Data API did with more than 200 (2026-10-08).
        max_take: Option<usize>,
    }

    impl Mock {
        fn new(records: Vec<(&'static str, Value)>) -> Self {
            Self {
                records,
                mutations: Vec::new(),
                queries: Vec::new(),
                fail_mutation: None,
                max_take: None,
            }
        }

        fn answer(&mut self, query: &str, variables: &str) -> Result<String, String> {
            let variables: Value = serde_json::from_str(variables).unwrap();
            if let Some(rest) = query.strip_prefix("mutation { ") {
                let name = rest.split('(').next().unwrap().to_string();
                if self.fail_mutation.is_some_and(|fail| name == fail) {
                    return Err(r#"{"errors":[{"message":"validation failed"}]}"#.into());
                }
                let count = variables["input"].as_array().unwrap().len();
                self.mutations
                    .push((name.clone(), variables["input"].clone()));
                let ids: Vec<Value> = (0..count).map(|i| json!({ "id": i })).collect();
                return Ok(json!({ "data": { name: ids } }).to_string());
            }
            self.queries.push((query.to_string(), variables.clone()));
            let take: usize = query
                .split("take: ")
                .nth(1)
                .and_then(|rest| rest.split(')').next())
                .and_then(|take| take.parse().ok())
                .unwrap();
            if self.max_take.is_some_and(|max| take > max) {
                return Err(r#"{"errors":[{"message":"unsupported request"}]}"#.into());
            }
            let model = query
                .split("FilterInput")
                .next()
                .unwrap()
                .trim_start_matches("query($where: ");
            let field = format!("all{model}");
            // Only `in` and `_or`/`eq` filters on one property are used.
            let filter = variables["where"].as_object().unwrap();
            let matches = |record: &Value| -> bool {
                if let Some(alternatives) = filter.get("_or") {
                    return alternatives.as_array().unwrap().iter().any(|alt| {
                        let (property, condition) = alt.as_object().unwrap().iter().next().unwrap();
                        // `eq` is only used for decimals, which the database compares by value.
                        format::match_key(&record[property], MatchKind::Decimal)
                            == format::match_key(&condition["eq"], MatchKind::Decimal)
                    });
                }
                let (property, condition) = filter.iter().next().unwrap();
                condition["in"]
                    .as_array()
                    .unwrap()
                    .contains(&record[property])
            };
            let results: Vec<Value> = self
                .records
                .iter()
                .filter(|(m, record)| *m == model && matches(record))
                .map(|(_, record)| record.clone())
                .collect();
            Ok(
                json!({ "data": { field: { "results": results, "totalCount": results.len() } } })
                    .to_string(),
            )
        }
    }

    fn run_with(table: &Table, params: &Params, mock: &mut Mock) -> Result<Summary, String> {
        run(table, params, &mut |query, variables| {
            mock.answer(query, variables)
        })
        .map(|outcome| match outcome {
            Outcome::Imported(summary) => summary,
            Outcome::ColumnMismatch(message) => panic!("unexpected column mismatch: {message}"),
        })
    }

    /// The Column errors message of a run, which must not reach the Data API.
    fn mismatch(table: &Table, params: &Params) -> String {
        let mut mock = Mock::new(vec![]);
        let outcome = run(table, params, &mut |query, variables| {
            mock.answer(query, variables)
        })
        .unwrap();
        assert!(mock.queries.is_empty() && mock.mutations.is_empty());
        match outcome {
            Outcome::ColumnMismatch(message) => message,
            Outcome::Imported(summary) => panic!("imported: {}", summary.text()),
        }
    }

    #[test]
    fn rows_become_created_records_with_formats_and_defaults() {
        let mut options = options(
            r#"{"Name": "first_name", "Age": "age", "Born": "birth_date", "Active": "is_active"}"#,
        );
        options.format_mapping =
            r#"{"Age": "number", "Born": "Date, dd-MM-yyyy", "Active": "checkbox"}"#;
        options.default_mapping = r#"{"source": "import"}"#;
        let params = Params::new(options).unwrap();
        let table = table(
            &["Name", "Age", "Born", "Active", "Other"],
            &[
                &["Ann", "30", "31-01-1994", "yes", "x"],
                &["Bob", "", "", "0"],
            ],
        );
        let mut mock = Mock::new(vec![]);
        let summary = run_with(&table, &params, &mut mock).unwrap();
        assert_eq!(summary.text(), "Records created: 2, records updated: 0");
        assert_eq!(
            mock.mutations,
            vec![(
                "createManyPerson".into(),
                json!([
                    {"firstName": "Ann", "age": 30, "birthDate": "1994-01-31", "isActive": true, "source": "import"},
                    {"firstName": "Bob", "age": null, "birthDate": null, "isActive": false, "source": "import"},
                ])
            )]
        );
    }

    #[test]
    fn a_bad_value_fails_before_anything_is_written() {
        let mut options = options(r#"{"Age": "age"}"#);
        options.format_mapping = r#"{"Age": "number"}"#;
        let params = Params::new(options).unwrap();
        let mut mock = Mock::new(vec![]);
        let error =
            run_with(&table(&["Age"], &[&["1"], &["two"]]), &params, &mut mock).unwrap_err();
        assert_eq!(
            error,
            "Row 3, column \"Age\": \"two\" is not a whole number. Nothing was imported"
        );
        assert!(mock.mutations.is_empty());
    }

    #[test]
    fn missing_columns_are_left_out_when_the_column_check_is_off() {
        let params = Params::new(options(r#"{"Name": "name", "Email*": "email"}"#)).unwrap();
        let mut mock = Mock::new(vec![]);
        run_with(
            &table(&["Name", "Other"], &[&["Ann", "x"]]),
            &params,
            &mut mock,
        )
        .unwrap();
        assert_eq!(mock.mutations[0].1, json!([{"name": "Ann"}]));
    }

    fn checked(import: &str, update: &str, check: ColumnCheck) -> Params {
        let mut options = options(import);
        options.update_mapping = update;
        options.column_check = check;
        Params::new(options).unwrap()
    }

    #[test]
    fn the_required_check_names_each_missing_starred_column_once() {
        let params = checked(
            r#"{"Email*": "email", "Name*": "name", "Age": "age"}"#,
            r#"{"Email*": "email"}"#,
            ColumnCheck::Required,
        );
        assert_eq!(
            mismatch(&table(&["Age"], &[&["3"]]), &params),
            "The columns of the file are not as expected. Missing columns: Email, Name. Nothing was imported."
        );
        // Age is not required, and the column may be named with its * in the file.
        let mut mock = Mock::new(vec![]);
        run_with(
            &table(&["Name", "Email*"], &[&["Ann", "a@b.nl"]]),
            &params,
            &mut mock,
        )
        .unwrap();
        assert_eq!(
            mock.mutations[0].1,
            json!([{"email": "a@b.nl", "name": "Ann"}])
        );
    }

    #[test]
    fn the_mapped_check_needs_every_column_of_both_mappings() {
        let mut options = options(r#"{"Name": "name", "Age": "age"}"#);
        options.update_mapping = r#"{"Nickname": "nickname"}"#;
        options.column_check = ColumnCheck::Mapped;
        options.deduplicate = true;
        options.unique_property = Some(UniqueProperty {
            name: "name",
            kind: "STRING",
        });
        let params = Params::new(options).unwrap();
        assert_eq!(
            mismatch(&table(&["Name", "Other"], &[&["Ann", "x"]]), &params),
            "The columns of the file are not as expected. Missing columns: Age, Nickname. Nothing was imported."
        );
        // Columns outside the mappings are fine.
        let mut mock = Mock::new(vec![]);
        run_with(
            &table(
                &["Name", "Age", "Nickname", "Other"],
                &[&["Ann", "3", "A", "x"]],
            ),
            &params,
            &mut mock,
        )
        .unwrap();
        assert_eq!(mock.mutations.len(), 1);
    }

    #[test]
    fn the_exact_check_also_names_unexpected_columns() {
        let params = checked(r#"{"Name": "name", "Age*": "age"}"#, "", ColumnCheck::Exact);
        assert_eq!(
            mismatch(
                &table(
                    &["Name", "Notes", "", "Notes", "Extra"],
                    &[&["Ann", "x", "", "y", "z"]]
                ),
                &params
            ),
            "The columns of the file are not as expected. Missing columns: Age. Columns that are not expected: Notes, Extra. Nothing was imported."
        );
        assert_eq!(
            mismatch(
                &table(&["Name", "Age*", "Notes"], &[&["Ann", "3", "x"]]),
                &params
            ),
            "The columns of the file are not as expected. Columns that are not expected: Notes. Nothing was imported."
        );
        // The mapped columns, in any order, with a * and an empty header from a trailing delimiter.
        let mut mock = Mock::new(vec![]);
        run_with(
            &table(&["Age*", "Name", ""], &[&["3", "Ann", ""]]),
            &params,
            &mut mock,
        )
        .unwrap();
        assert_eq!(mock.mutations[0].1, json!([{"name": "Ann", "age": "3"}]));
    }

    #[test]
    fn the_update_mapping_is_not_checked_without_deduplication() {
        // The Update mapping is only read with Deduplicate on, so its columns are not required.
        for check in [ColumnCheck::Mapped, ColumnCheck::Exact] {
            let params = checked(r#"{"Name": "name"}"#, r#"{"Nickname": "nickname"}"#, check);
            let mut mock = Mock::new(vec![]);
            let summary = run_with(&table(&["Name"], &[&["Ann"]]), &params, &mut mock).unwrap();
            assert_eq!(summary.created, 1);
            // With the Exact check a Nickname column is not expected either.
            if check == ColumnCheck::Exact {
                assert!(
                    mismatch(&table(&["Name", "Nickname"], &[&["Ann", "A"]]), &params)
                        .contains("Columns that are not expected: Nickname.")
                );
            }
        }
    }

    #[test]
    fn the_required_check_needs_the_unique_column() {
        let mut options = options(r#"{"Email": "email", "Name": "name"}"#);
        options.column_check = ColumnCheck::Required;
        options.deduplicate = true;
        options.unique_property = Some(UniqueProperty {
            name: "email",
            kind: "EMAIL_ADDRESS",
        });
        let params = Params::new(options).unwrap();
        assert_eq!(
            mismatch(&table(&["Name"], &[&["Ann"]]), &params),
            "The columns of the file are not as expected. Missing columns: Email. Nothing was imported."
        );
    }

    #[test]
    fn the_required_check_reports_a_file_without_any_mapped_column() {
        // No * keys, and the wrong delimiter: the step must not fail, Column errors says it.
        let params = checked(
            r#"{"Name": "name", "Age": "age"}"#,
            "",
            ColumnCheck::Required,
        );
        assert_eq!(
            mismatch(&table(&["Name;Age"], &[&["Ann;3"]]), &params),
            "The columns of the file are not as expected. Missing columns: Name, Age. The file has the columns: Name;Age. Nothing was imported."
        );
    }

    #[test]
    fn the_exact_check_names_a_column_that_appears_twice() {
        let params = checked(r#"{"Name": "name", "Age": "age"}"#, "", ColumnCheck::Exact);
        for headers in [["Name", "Age", "Name"], ["Name", "Age", "Name*"]] {
            assert_eq!(
                mismatch(&table(&headers, &[&["Ann", "3", "Bob"]]), &params),
                "The columns of the file are not as expected. Columns that appear more than once: Name. Nothing was imported."
            );
        }
    }

    #[test]
    fn a_header_with_a_space_before_the_star_names_the_column() {
        // A mapping key `Email *` is the column `Email`; a template header `Email *` is too.
        for check in [ColumnCheck::Off, ColumnCheck::Required, ColumnCheck::Exact] {
            let params = checked(r#"{"Email *": "email", "Name": "name"}"#, "", check);
            let mut mock = Mock::new(vec![]);
            run_with(
                &table(&["Email *", "Name"], &[&["a@b.nl", "Ann"]]),
                &params,
                &mut mock,
            )
            .unwrap();
            assert_eq!(
                mock.mutations[0].1,
                json!([{"email": "a@b.nl", "name": "Ann"}]),
                "{check:?}"
            );
        }
    }

    #[test]
    fn the_header_that_is_exactly_the_column_name_is_read() {
        let params = Params::new(options(r#"{"Name": "name"}"#)).unwrap();
        let read = |headers: &[&str]| {
            let mut mock = Mock::new(vec![]);
            run_with(&table(headers, &[&["Ann", "3", "Bob"]]), &params, &mut mock).unwrap();
            mock.mutations[0].1.clone()
        };
        // `Name` wins over a starred template column, before or after it.
        assert_eq!(read(&["Name*", "Age", "Name"]), json!([{"name": "Bob"}]));
        assert_eq!(read(&["Name", "Age", "Name*"]), json!([{"name": "Ann"}]));
        // Without an exact `Name`, the first header that names the column.
        assert_eq!(read(&["Name*", "Age", "Name *"]), json!([{"name": "Ann"}]));
    }

    #[test]
    fn rows_with_the_same_new_unique_value_create_one_record() {
        let mut options = options(r#"{"Email": "email", "Name": "name", "Age": "age"}"#);
        options.update_mapping = r#"{"Email": "email", "Age": "age"}"#;
        options.deduplicate = true;
        options.unique_property = Some(UniqueProperty {
            name: "email",
            kind: "EMAIL_ADDRESS",
        });
        let params = Params::new(options).unwrap();
        let mut mock = Mock::new(vec![]);
        let summary = run_with(
            &table(
                &["Email", "Name", "Age"],
                &[
                    &["new@x.nl", "Ann", "1"],
                    &["other@x.nl", "Bob", "5"],
                    &["new@x.nl", "Annie", "2"],
                ],
            ),
            &params,
            &mut mock,
        )
        .unwrap();
        assert_eq!(
            summary.text(),
            "Records created: 2, records updated: 0; rows merged into an earlier row with the same \"Email\": 1"
        );
        // The later row's Update mapping values go on top: Age 2, the Name of the first row.
        assert_eq!(
            mock.mutations,
            vec![(
                "createManyPerson".into(),
                json!([
                    {"email": "new@x.nl", "name": "Ann", "age": "2"},
                    {"email": "other@x.nl", "name": "Bob", "age": "5"},
                ])
            )]
        );
    }

    #[test]
    fn rows_matching_the_same_record_update_it_once_and_spaces_do_not_count() {
        let mut options = options(r#"{"Email": "email", "Name": "name", "Age": "age"}"#);
        options.update_mapping = r#"{"Email": "email", "Age": "age"}"#;
        options.deduplicate = true;
        options.unique_property = Some(UniqueProperty {
            name: "email",
            kind: "EMAIL_ADDRESS",
        });
        let params = Params::new(options).unwrap();
        let mut mock = Mock::new(vec![("Person", json!({"id": 41, "email": "ann@x.nl"}))]);
        let summary = run_with(
            &table(
                &["Email", "Name", "Age"],
                &[
                    &["ann@x.nl ", "Ann", "1"],
                    &["new@x.nl\t", "Bob", "5"],
                    &[" ann@x.nl", "Annie", "2"],
                ],
            ),
            &params,
            &mut mock,
        )
        .unwrap();
        assert_eq!(
            summary.text(),
            "Records created: 1, records updated: 1; rows merged into an earlier row with the same \"Email\": 1"
        );
        // The values are looked up and stored without the spaces around them.
        assert_eq!(
            mock.queries[0].1,
            json!({"where": {"email": {"in": ["ann@x.nl", "new@x.nl"]}}})
        );
        // One upsert for record 41, with the later row's values on top.
        assert_eq!(
            mock.mutations,
            vec![
                (
                    "createManyPerson".into(),
                    json!([{"email": "new@x.nl", "name": "Bob", "age": "5"}])
                ),
                (
                    "upsertManyPerson".into(),
                    json!([{"email": "ann@x.nl", "age": "2", "id": 41}])
                ),
            ]
        );
    }

    #[test]
    fn a_relation_value_is_looked_up_without_the_spaces_around_it() {
        let params =
            Params::new(options(r#"{"Name": "name", "Company": "company.name"}"#)).unwrap();
        let mut mock = Mock::new(vec![("Company", json!({"id": 7, "name": "Acme"}))]);
        run_with(
            &table(
                &["Name", "Company"],
                &[&["Ann", "Acme "], &["Bob", " Acme"]],
            ),
            &params,
            &mut mock,
        )
        .unwrap();
        assert_eq!(
            mock.queries[0].1,
            json!({"where": {"name": {"in": ["Acme"]}}})
        );
        assert_eq!(
            mock.mutations[0].1,
            json!([{"name": "Ann", "company": 7}, {"name": "Bob", "company": 7}])
        );
    }

    #[test]
    fn a_file_without_mapped_columns_is_listed_once_without_empty_headers() {
        let params = checked(r#"{"Name": "name", "Age": "age"}"#, "", ColumnCheck::Exact);
        assert_eq!(
            mismatch(&table(&["Name;Age;", ""], &[&["Ann;3;", ""]]), &params),
            "The columns of the file are not as expected. Missing columns: Name, Age. The file has the columns: Name;Age;. Nothing was imported."
        );
    }

    #[test]
    fn a_column_mismatch_comes_before_the_no_columns_error() {
        let params = checked(r#"{"Name": "name"}"#, "", ColumnCheck::Mapped);
        assert!(
            mismatch(&table(&["Name;Age"], &[&["Ann;3"]]), &params)
                .contains("Missing columns: Name.")
        );
    }

    #[test]
    fn no_mapped_column_in_the_file_points_at_the_delimiter() {
        let params = Params::new(options(r#"{"Name": "name"}"#)).unwrap();
        let error = run_with(
            &table(&["Name;Age"], &[&["Ann;3"]]),
            &params,
            &mut Mock::new(vec![]),
        )
        .unwrap_err();
        assert!(
            error.contains("The file has the columns: Name;Age"),
            "{error}"
        );
        assert!(error.contains("Delimiter"), "{error}");

        // The Delimiter does nothing for an Excel file, so it is not named there.
        let excel = Table {
            excel: true,
            ..table(&["Naam", "Leeftijd"], &[&["Ann", "3"]])
        };
        let error = run_with(&excel, &params, &mut Mock::new(vec![])).unwrap_err();
        assert!(
            error.ends_with("The file has the columns: Naam, Leeftijd. Check the column names"),
            "{error}"
        );
    }

    #[test]
    fn relations_are_looked_up_by_property() {
        let params = Params::new(options(
            r#"{"Name": "name", "Company": "company.legal_name"}"#,
        ))
        .unwrap();
        let mut mock = Mock::new(vec![
            ("Company", json!({"id": 7, "legalName": "Acme"})),
            ("Company", json!({"id": 8, "legalName": "Beta"})),
        ]);
        let summary = run_with(
            &table(
                &["Name", "Company"],
                &[
                    &["Ann", "Acme"],
                    &["Bob", "Nope"],
                    &["Cy", ""],
                    &["Di", "Acme"],
                ],
            ),
            &params,
            &mut mock,
        )
        .unwrap();
        assert_eq!(
            summary.text(),
            "Records created: 4, records updated: 0; relation values without a matching record: 1"
        );
        assert_eq!(
            mock.queries,
            vec![(
                "query($where: CompanyFilterInput) { allCompany(where: $where, sort: { field: id, order: ASC }, skip: 0, take: 5000) { results { id legalName } totalCount } }".into(),
                json!({"where": {"legalName": {"in": ["Acme", "Nope"]}}})
            )]
        );
        assert_eq!(
            mock.mutations[0].1,
            json!([
                {"name": "Ann", "company": 7},
                {"name": "Bob", "company": {}},
                {"name": "Cy", "company": {}},
                {"name": "Di", "company": 7},
            ])
        );
    }

    #[test]
    fn lookups_ask_for_5000_and_fall_back_to_200_when_that_is_refused() {
        let mut options = options(r#"{"Email": "email"}"#);
        options.deduplicate = true;
        options.unique_property = Some(UniqueProperty {
            name: "email",
            kind: "EMAIL_ADDRESS",
        });
        let params = Params::new(options).unwrap();
        let emails: Vec<String> = (0..250).map(|n| format!("p{n}@x.nl")).collect();
        let rows: Vec<Vec<&str>> = emails.iter().map(|email| vec![email.as_str()]).collect();
        let rows: Vec<&[&str]> = rows.iter().map(|row| row.as_slice()).collect();
        let file = table(&["Email"], &rows);
        let existing = || vec![("Person", json!({"id": 41, "email": "p220@x.nl"}))];

        // Accepted: one request for all 250 values.
        let mut mock = Mock::new(existing());
        let summary = run_with(&file, &params, &mut mock).unwrap();
        assert_eq!(summary.updated, 1);
        assert_eq!(mock.queries.len(), 1);
        assert!(mock.queries[0].0.contains("take: 5000"));

        // Refused: the same values again in requests of 200, and the import still runs.
        let mut mock = Mock::new(existing());
        mock.max_take = Some(200);
        let summary = run_with(&file, &params, &mut mock).unwrap();
        assert_eq!((summary.created, summary.updated), (249, 1));
        let asked: Vec<(bool, usize)> = mock
            .queries
            .iter()
            .map(|(query, variables)| {
                (
                    query.contains("take: 5000"),
                    variables["where"]["email"]["in"].as_array().unwrap().len(),
                )
            })
            .collect();
        assert_eq!(asked, [(true, 250), (false, 200), (false, 50)]);
    }

    #[test]
    fn deduplication_updates_matched_records_and_skips_empty_keys() {
        let mut options = options(r#"{"Code": "code", "Name": "name"}"#);
        options.deduplicate = true;
        options.unique_property = Some(UniqueProperty {
            name: "code",
            kind: "INTEGER",
        });
        options.update_mapping = r#"{"Name": "display_name"}"#;
        options.default_mapping = r#"{"imported": true}"#;
        let params = Params::new(options).unwrap();
        let mut mock = Mock::new(vec![("Person", json!({"id": 41, "code": 2}))]);
        let summary = run_with(
            &table(
                &["Code", "Name"],
                &[
                    &["1", "New"],
                    &["2", "Old"],
                    &["", "Empty"],
                    &["2.0", "Again"],
                ],
            ),
            &params,
            &mut mock,
        )
        .unwrap();
        assert_eq!(
            summary.text(),
            "Records created: 1, records updated: 1; rows skipped because \"Code\" is empty: 1; rows merged into an earlier row with the same \"Code\": 1"
        );
        // Numbers are sent as numbers and each value once.
        assert_eq!(
            mock.queries[0].1,
            json!({"where": {"code": {"in": [1, 2]}}})
        );
        assert_eq!(
            mock.mutations,
            vec![
                (
                    "createManyPerson".into(),
                    json!([{"code": "1", "name": "New", "imported": true}])
                ),
                (
                    "upsertManyPerson".into(),
                    // `2` and `2.0` are one record: one upsert, the later row's values on top.
                    json!([{"id": 41, "displayName": "Again", "imported": true}])
                ),
            ]
        );
    }

    #[test]
    fn deduplication_without_an_update_mapping_updates_with_the_import_mapping() {
        let mut options = options(r#"{"Email": "email", "Name": "name"}"#);
        options.deduplicate = true;
        options.unique_property = Some(UniqueProperty {
            name: "email",
            kind: "EMAIL_ADDRESS",
        });
        let params = Params::new(options).unwrap();
        let mut mock = Mock::new(vec![("Person", json!({"id": "5", "email": "a@b.nl"}))]);
        run_with(
            &table(&["Email", "Name"], &[&["a@b.nl", "Ann"]]),
            &params,
            &mut mock,
        )
        .unwrap();
        assert_eq!(
            mock.mutations,
            vec![(
                "upsertManyPerson".into(),
                json!([{"id": "5", "email": "a@b.nl", "name": "Ann"}])
            )]
        );
    }

    #[test]
    fn decimal_keys_are_matched_with_eq() {
        let mut options = options(r#"{"Price": "price"}"#);
        options.deduplicate = true;
        options.unique_property = Some(UniqueProperty {
            name: "price",
            kind: "PRICE",
        });
        options.format_mapping = r#"{"Price": "decimal"}"#;
        let params = Params::new(options).unwrap();
        let mut mock = Mock::new(vec![("Person", json!({"id": 1, "price": "12.50"}))]);
        let summary = run_with(
            &table(&["Price"], &[&["12,50"], &["3"]]),
            &params,
            &mut mock,
        )
        .unwrap();
        assert_eq!(summary.text(), "Records created: 1, records updated: 1");
        assert_eq!(
            mock.queries[0].1,
            json!({"where": {"_or": [{"price": {"eq": "12.5"}}, {"price": {"eq": "3"}}]}})
        );
    }

    #[test]
    fn a_failed_write_says_what_was_written() {
        let mut options = options(r#"{"Code": "code"}"#);
        options.deduplicate = true;
        options.unique_property = Some(UniqueProperty {
            name: "code",
            kind: "STRING",
        });
        let params = Params::new(options).unwrap();
        let mut mock = Mock::new(vec![("Person", json!({"id": 1, "code": "a"}))]);
        mock.fail_mutation = Some("upsertManyPerson");
        let error = run_with(&table(&["Code"], &[&["a"], &["b"]]), &params, &mut mock).unwrap_err();
        assert_eq!(
            error,
            "Updating the records of rows 2 to 2 failed: validation failed. Written before this: 1 created, 0 updated. These stay: running the import again creates them again unless Deduplicate records is on"
        );
    }

    #[test]
    fn configuration_mistakes_are_found_before_the_download() {
        let check = |options: Options| Params::new(options).unwrap_err();
        assert!(check(options("")).contains("The Import mapping is empty"));
        let mut o = options(r#"{"A": "a"}"#);
        o.model = "";
        assert!(check(o).contains("Select the model"));
        let mut o = options(r#"{"A": "a"}"#);
        o.format_mapping = r#"{"B": "number"}"#;
        assert!(check(o).contains("\"B\" in the Format mapping is not in the Import mapping"));
        let mut o = options(r#"{"A": "a"}"#);
        o.deduplicate = true;
        assert!(check(o).contains("select the Unique property"));
        let unique = |import, name, kind| {
            let mut o = options(import);
            o.deduplicate = true;
            o.unique_property = Some(UniqueProperty { name, kind });
            o
        };
        assert!(
            check(unique(r#"{"A": "a"}"#, "b", "STRING"))
                .contains("\"b\" is not in the Import mapping")
        );
        // A relation's property is not the model's own.
        assert!(
            check(unique(r#"{"A": "company.name"}"#, "name", "STRING"))
                .contains("not in the Import mapping")
        );
        // Two columns for one property, or two rows for one column, are refused for any
        // mapping (`mapping::mapped_columns`); the second was the case that panicked.
        assert!(
            check(unique(r#"{"A": "a", "B": "a"}"#, "a", "STRING"))
                .contains("maps the columns \"A\" (a) and \"B\" (a) to the same field \"a\"")
        );
        assert!(
            check(unique(
                r#"{"Email": "company.name", "Email*": "email"}"#,
                "email",
                "STRING"
            ))
            .contains("two rows for the column \"Email\" (keys \"Email\" and \"Email*\")")
        );
        assert!(
            check(unique(r#"{"A": "a"}"#, "a", "DATE_TIME"))
                .contains("is a date time property, which cannot identify a record")
        );
        // A format may name a required column with its *.
        let mut o = options(r#"{"A*": "a"}"#);
        o.format_mapping = r#"{"A*": "number"}"#;
        assert!(Params::new(o).is_ok());
    }

    #[test]
    fn a_unique_property_through_a_relation_is_refused() {
        assert!(check_unique_path(&[]).is_ok());
        assert!(check_unique_path(&["email"]).is_ok());
        assert!(
            check_unique_path(&["company", "name"])
                .unwrap_err()
                .contains("\"company.name\" is a property of a relation")
        );
    }

    #[test]
    fn the_unique_property_gives_the_column_and_its_type() {
        for (kind, expected) in [
            ("STRING", UniqueType::Text),
            ("EMAIL_ADDRESS", UniqueType::Text),
            ("integer", UniqueType::Number),
            ("AUTO_INCREMENT", UniqueType::Number),
            ("PRICE", UniqueType::Decimal),
            ("DECIMAL", UniqueType::Decimal),
        ] {
            assert_eq!(
                UniqueType::of_property("code", kind),
                Some(expected),
                "{kind}"
            );
        }
        assert_eq!(
            UniqueType::of_property("id", "INTEGER"),
            Some(UniqueType::Id)
        );
        assert_eq!(UniqueType::of_property("done", "BOOLEAN"), None);

        // The property's name as the database or as the Data API has it.
        for name in ["customer_code", "customerCode"] {
            let mut o = options(r#"{"Name": "name", "Customer code*": "customer_code"}"#);
            o.deduplicate = true;
            o.unique_property = Some(UniqueProperty {
                name,
                kind: "INTEGER",
            });
            let params = Params::new(o).unwrap();
            assert_eq!(
                params.dedup,
                Some((String::from("Customer code"), UniqueType::Number)),
                "{name}"
            );
        }
    }

    #[test]
    fn records_are_written_in_chunks() {
        let params = Params::new(options(r#"{"N": "n"}"#)).unwrap();
        let numbers: Vec<String> = (0..WRITE_CHUNK + 1).map(|n| n.to_string()).collect();
        let rows: Vec<Vec<&str>> = numbers.iter().map(|n| vec![n.as_str()]).collect();
        let rows: Vec<&[&str]> = rows.iter().map(Vec::as_slice).collect();
        let mut mock = Mock::new(vec![]);
        let summary = run_with(&table(&["N"], &rows), &params, &mut mock).unwrap();
        assert_eq!(summary.created, WRITE_CHUNK + 1);
        assert_eq!(mock.mutations.len(), 2);
        assert_eq!(mock.mutations[1].1.as_array().unwrap().len(), 1);
    }
}
