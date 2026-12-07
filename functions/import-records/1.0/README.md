# Import from CSV or Excel

Downloads a CSV or Excel file, converts its rows into records of a model and writes them through
the Data API: new records with `createMany<Model>`, existing records (with deduplication on) with
`upsertMany<Model>`. A Rust port of the ActionsJS step `importCSV` 3.3
(Betty-Blocks-Services/import-csv).

**Status:** built for `wasm32-wasip2`, unit-tested and component-tested (`cargo test -p
import-records`). **Run on a canvas** (2026-11-26 to 2026-11-30): CSV imports with and without
deduplication, up to 100,000 rows. Relations, Excel files and the Column check have not run on a
canvas yet: see "Tested on a canvas, and not yet".

## Options

| Option | Notes |
|---|---|
| Import file | A Value option (allowed kinds `STRING` and `FILE`, WIT `betty-value`): a file, such as the file property of a record (`{"name": ..., "url": ...}`; its `url` is used), or the URL of a file as text (typed, or from an Expression step). A file turned into text is read as a file too. The URL must be `https://` (or `http://`). Spaces and other characters a URL may not contain (as in a file property URL with the file name in it) are percent-encoded. A `#` or `?` in a file name cannot be told apart from the URL's fragment or query and breaks the download. Up to 5 redirects are followed |
| Import file type | CSV or Excel (values `csv`, `excel`, WIT `enum file-type`). Excel reads the first sheet of an xlsx, xlsm, xls or ods file |
| Delimiter | Detect, `;`, `,`, `\|` or tab (values `auto`, `semicolon`, `comma`, `pipe`, `tab`, WIT `enum delimiter`). Detect counts each one in the header row and picks the most common one; on a tie the first of `,` `;` tab `|`, and `,` when there is none. CSV only |
| Import model | The model the records go into |
| Import mapping | KEY = column name in the file, VALUE = database name (`first_name`) or `model.property` for a belongs-to relation (`company.name`). A KEY ending in `*` marks a column that must be in the file when the Column check is Required columns; with the check Off it has no effect |
| Format mapping for import columns | KEY = column name, VALUE = `checkbox`, `decimal` (or `price`), `number`, `text`, `Date, <format>`, `Time, <format>` or `Datetime, <format>`. `Date` alone means `Date, dd-MM-yyyy`. `Date\|dd-MM-yyyy` (the export step's notation) works too |
| Default mapping | KEY = database name of a property or relation, VALUE = the value set on every record, both new and updated (as in the ActionsJS step): with Deduplicate records on, a default overwrites that property on every matched record |
| Deduplicate records | Off by default. When on, rows whose Unique property value matches an existing record update that record |
| Unique property | A Property option of the Import model (WIT `option<list<betty-property-path>>`: native Upsert's Unique By is a `list<...>`, but this option is not required and arrives as `null` when empty): the property that identifies a record. The Import mapping must map exactly one column to it; that column's values are matched. If that column is not in the file, nothing is imported: the step fails with the Column check Off, and reports it in Column errors otherwise. A property of a relation (a path like `company.name`) fails the step. With `id` as the Unique property, the ids in the file can update any record of the model that the action may change, so only use it for files you trust. Its kind sets how: integer and serial (and the id) as whole numbers, decimal and price as decimals, the other kinds (string, text, email address, URL, list) as text |
| Update mapping for existing records | Like the Import mapping, used instead of it for updated records. Empty: updated records get the Import mapping |
| Column check | Off (default), Required columns (`*` keys), All mapped columns (the Import mapping, and the Update mapping when Deduplicate records is on) or Exact match (all mapped columns, each once, and no other columns in the file). Values `off`, `required`, `mapped`, `exact`, WIT `enum column-check`. See "Catching a column mismatch" |
| Column errors | Empty when the file passes the Column check. Otherwise a message for the user, e.g. `The columns of the file are not as expected. Missing columns: Email. Columns that are not expected: Mail. Nothing was imported.` |
| Result | `Records created: 10, records updated: 2`, followed by the numbers of skipped rows, merged rows and unmatched relation values when there are any. On a column mismatch: `Records created: 0, records updated: 0` |

## Behaviour

- **Every value is converted before anything is written.** A value that does not fit its format
  fails the step with the row number and column name, e.g. `Row 14, column "Age": "1.250" is not a
  whole number (write it without thousands separators, e.g. 1000). Nothing was imported` (the hint
  about separators only follows a value made of digits and separators). Relation and duplicate lookups also run before the first
  write.
- **The writes are not one transaction.** Records are sent in chunks of 10,000 per request, creates
  first, then updates. When a chunk fails, the error names its rows and how many records were already
  written; those stay. A chunk with one invalid record fails as a whole.
- **Values:**
  - Without a format, a CSV value is text and an Excel cell keeps its type (number, yes/no, text).
    An Excel date without a format becomes `yyyy-MM-dd`, or `yyyy-MM-dd HH:mm:ss` when it has a time.
  - `text`: the value as text (an Excel number `12` becomes `"12"`).
  - `number`: a whole number. `12.0` and `12,00` are accepted; `12.5` is an error, and so are `1.000`
    and `1,000` (the step cannot tell a thousands separator from a decimal one), and `1e3`.
  - `decimal`/`price`: sent as text with a `.`, without rounding. `12,5` becomes `12.5`, and `12`
    becomes `12.00` (as in the ActionsJS step). With both `.` and `,` in a value, the last one is the
    decimal separator (`1.234,56` and `1,234.56` are both `1234.56`).
  - `checkbox`: `true`/`false`, `1`/`0`, `yes`/`no`, `ja`/`nee` (any case).
  - `Date`/`Time`/`Datetime`: read with the format, sent as `yyyy-MM-dd`, `HH:mm:ss` or
    `yyyy-MM-dd HH:mm:ss` (the strings the ActionsJS step sent). Supported letters: `y` (`yy` is
    1969–2068), `M` (`MMM` `Jan`, `MMMM` `January`, English), `d`, `H`, `h` with `a` (AM/PM), `m`, `s`
    and `S`; text in single quotes is literal. Numbers may have fewer digits than the pattern
    (`dd-MM-yyyy` reads `1-2-2024`). An ISO date (`2024-01-31`, with or without a time) is accepted
    in any date column. An Excel date cell is used as it is, whatever the pattern. An Excel date
    number in a cell without a date format is read with the workbook's date system (1900, or 1904
    in a workbook that uses it, e.g. one from old Excel for Mac).
  - An empty cell, or one with only spaces, is `null`.
- **Missing columns:** a mapped column that the Column check does not require (any column with the
  check off, a column without `*` under Required) and that is not in the file is left out of the
  records (not set to `null`). If none of the Import mapping's columns is in the file, the step
  fails and lists the file's columns, which usually means the wrong delimiter or a typo; with the
  Column check on, this is reported in Column errors instead.
- **Relations** (`company.name`): the related model is assumed to have the name of the relation
  (`Company`), as in the ActionsJS step. The step looks up the records whose `name` is one of the
  file's values (5000 values per request, see Requests) and sets the relation to the id of the
  first match. Text is matched without the spaces around it (`Acme ` finds `Acme`). A value without
  a match sets the relation to `{}`, as the ActionsJS step did, and is counted in the Result.
  Give the column a `number` or `decimal` format when the related property is not text.
- **Deduplication:** the existing records are looked up by the values of the column mapped to the
  Unique property (5000 per request, as GraphQL variables, `in` for text, numbers and ids, `_or` of
  `eq` for decimals, sorted by id so pages do not overlap). Rows with an empty unique value are skipped and counted in the Result. A text value is matched, and
  stored, without the spaces around it (`ann@x.nl ` updates `ann@x.nl`). Rows with the same value
  are merged, as if the rows were imported one by one: two rows matching the same existing record
  update it once, and two rows with the same new value create one record. The later row's values (by
  the Update mapping, or the Import mapping if that is empty) go on top of the earlier row's, and the
  Result counts the merged rows.
- **CSV:** UTF-8 (a byte order mark is removed), UTF-16 with a byte order mark, and Windows-1252
  for files that are not valid UTF-8 (what Excel's "CSV (comma delimited)" writes on Windows).
  Quoted values may hold delimiters, quotes (`""`) and line breaks. Header names are trimmed. Rows
  with only empty values are skipped. Row numbers in errors are the line numbers in the file.
- **Download:** files over 100 MB are refused. The connection times out after 30 seconds; a
  server that connects but never sends the file is stopped only by the action's own time limit.
- **Speed** (canvas, 2026-11-30): without deduplication, 50,000 rows in 12 seconds and 100,000 rows
  in about 24 seconds, in requests of 10,000 (50,000 rows took 25 seconds in requests of 500).
  With requests of 500, 5,000 rows with deduplication took 23 seconds; not measured again with
  10,000.
- **Requests:** every lookup page and every write chunk is one Data API request, towards the Data
  API's rate limit. Lookups ask for 5000 values and records per request. The Data API accepted at
  most 200 per request when this step was written, and is reported to accept 5000 now (not verified
  here). When a request with 5000 fails (a `take` that is refused, or a query over the 5 s query
  timeout), it is asked again with 200, and the rest of the import uses 200, as in export-records.

### Catching a column mismatch

With the Column check on, a file whose columns do not pass the check is not imported, and **the
step does not fail**: it ends normally with the message in Column errors, and Result says
`Records created: 0, records updated: 0`. An action cannot catch a failed step, so the mismatch is
an output the builder can check.

> **Add the Condition step below whenever the Column check is on.** Without it, an action whose
> file has the wrong columns ends as if it succeeded: nothing is imported, and nobody is told.

1. Add a Condition step after the import step that checks whether Column errors is empty.
2. On the not-empty branch, return Column errors to the user (as the action's output, shown in an
   alert on the page), or return your own text.

The check runs on the header row before any row is converted or any request is sent. Column names
are compared exactly (case and spaces inside the name count; spaces around it are trimmed), a
column may be named with its `*` in the file (`Email*` or `Email *`, read like a mapping key; a
header that is exactly `Email` wins over a starred one), and empty header cells (a trailing delimiter) are not
counted as unexpected columns. Which columns are checked:

- The Update mapping only counts when Deduplicate records is on, because only then is it read.
- Under Required, the column mapped to the Unique property is required too, with or without `*`.
- When none of the Import mapping's columns is in the file (often the wrong Delimiter), every
  column of the Import mapping is reported as missing, and the message lists the file's columns
  (without empty headers) instead of listing them as unexpected.
- Under Exact, a mapped column that appears more than once (`Name` twice, or `Name` and `Name*`)
  is reported: only one would be read (the header that is exactly the name, otherwise the first).

Each missing or unexpected column is named once, in mapping order and file order. Problems with the values themselves (a date that does not match its format) still
fail the step.

### Differences from the ActionsJS step

- **No batched processing** (the six batch options). The ActionsJS step needed it for the 1-minute
  action limit; a Wasm action may run for 10 minutes. It can come back in a later version if large
  files need it.
- **No Logging option.** It would need the `wasi:logging` import, which has not been tried in a
  custom step.
- **Wrong values fail the step** instead of being imported as `null` or empty text (dates, numbers,
  decimals) or as `true` (checkbox: the ActionsJS step read any unknown text, `no` included, as
  `true`).
- **Validate required columns is now the Column check**, which can also require every mapped
  column or an exact match, and reports a mismatch in an output instead of failing the step.
- **Mistakes in the options fail the step** before the download: a Format mapping key that is not a
  mapped column, an unknown format kind (the ActionsJS step read it as a date), `Time`/`Datetime`
  without a format, an invalid property name, Deduplicate on without a Unique property or with one that no column is
  mapped to.
- **The duplicate lookup is filtered.** The ActionsJS step's `getAll` dropped the `where` filter, so
  it read every record of the model (and failed above 20,000).
- **A missing column is left out** instead of setting the property to `null`, so an update with
  a column missing from the file does not clear that property.
- **The Update mapping supports relations and formats.** The ActionsJS step formatted only columns of
  the Import mapping and wrote a relation in the Update mapping as a plain property.
- **Decimals keep their digits.** The ActionsJS step rounded to 2 decimals and replaced only the first
  `,`.
- **The Result** says how many records were created and updated (the ActionsJS step returned
  `Finished processing N import lines.`).
- **Fewer date letters, read leniently.** Only the letters listed above are known; date-fns knew more
  (`do`, `L`, `EEEE`, ...). Numbers are read leniently (`d-M-yyyy` and `dd-MM-yyyy` read the same text).
- **Empty CSV values are `null`**, not empty text.
- **The Unique property is a property**, not a column name with a separate Unique record type: the
  type comes from the property's kind.
- Option names are kebab-case (`file`, not `fileUrl`): an action that used the ActionsJS step has
  to be configured again.

## Known issue: an empty 500 with debug logging and a file property

With debug logging on for the action and a file property in the Import file option, the action
answers the caller with `{"errors": [{"extensions": {"runtime": "wasmcloud", "statusCode": 500},
"message": ""}]}`, although the import ran completely and the action log shows no error. With debug
logging off, or with the URL as text, the response is fine. Seen on a canvas on 2026-11-29; most
likely the platform's debug logging of the file value, not the step (see the learnings log).

## Tested on a canvas, and not yet

Ran on a canvas (test app, 2026-11-26 to 2026-11-30):

- Downloading over `wasi:http` from a file property URL (once spaces in it were encoded) and from a
  URL as text; the Import mapping as a Map; a CSV import with `createMany<Model>(input: $input)`
  and, with Deduplicate records on, `upsertMany<Model>(input: $input)` through the host `request`
  function with the `helper-context`; the duplicate lookup with `$where: <Model>FilterInput`; the
  text Result.
- The Unique property option: with no property selected (it arrives as `null`, so the parameter is
  `option<list<...>>`), Deduplicate off runs and Deduplicate on fails with "select the Unique
  property"; deduplication on an email, number, decimal, price and the id property; an Import
  mapping value as `about_me` and as `aboutMe`. The picker offers only the kinds the function.json
  schema allows, so a phone number or IBAN property cannot be selected.
- The speeds under Behaviour, up to 100,000 rows.

Not yet run on a canvas:

- The lookup sorted by id (`sort: { field: id, order: ASC }`), and deduplication timing with
  requests of 10,000.
- **The Column check and its two outputs** (record return `import-result` with `result` and
  `column-errors`, the first written `%result` in the WIT because `result` is a WIT keyword): that
  both bind on the canvas, and that a Condition step on an empty Column errors works.
- **Belongs-to relations**: a plain id, and `{}` for no match, as in the ActionsJS step.
- **Excel** files (xlsx, xls, ods).
- **An action input variable of kind File** (a file uploaded in a form, not stored in a record) as
  the Import file: if it holds a reference rather than a URL, the step cannot download it and says
  the Import file is not a file with a url.
- **Default mapping values** for checkbox, number and relation properties: if a Map value typed as
  `true` or `4` arrives as text, the Data API may refuse it.
- **The messages changed after the canvas runs** (2026-12-07): two rows for one column or one
  field in a mapping, the Excel hint without the Delimiter, the number hint, the download hints and
  the refused https-to-http redirect, and the failed-write message.
- **Size:** the file, its rows and the records are held in memory, and a CSV takes much more
  memory than its size; no upper limit on rows has been found, the largest file run had 100,000
  rows.

## Tests

`cargo test -p import-records` runs the unit tests and `tests/mod.rs`, which runs the built
component (`just build` first; needs Rust 1.94+ for wasmtime) with a stubbed `wasi:http` download
and a mocked Data API. `parse_map`, `json_kind`, `snake_to_camel` and `is_name` in `src/mapping.rs` also exist in the
export-records step, which is not on `main` yet: once both are, keep the copies the same.

## Building

From the repository root, `just build` builds every step for `wasm32-wasip2` and copies
`import_records.wasm` into this folder. `just step-lint` checks `function.json` against the WIT.
