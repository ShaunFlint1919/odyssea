//! Designer spreadsheet (CSV) → typed JSON / compact binary tables, driven
//! by the same schema used by `scr-schema`.

use crate::diag::Diagnostic;
use crate::schema::{FieldSpec, FieldType, Schema};
use serde_json::{Map, Value as Json};
use std::collections::{BTreeMap, HashMap};

/// One CSV cell with its source position.
#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    pub text: String,
    pub line: u32,
    pub col: u32,
}

/// RFC 4180 CSV parser: quoted fields, doubled quotes, embedded newlines,
/// CRLF. Blank lines are skipped. Errors carry line:col.
pub fn parse_csv(src: &str) -> Result<Vec<Vec<Cell>>, (u32, u32, String)> {
    let mut rows = Vec::new();
    let mut row: Vec<Cell> = Vec::new();
    let mut cur = String::new();
    let (mut line, mut col) = (1u32, 1u32);
    let (mut cell_line, mut cell_col) = (1u32, 1u32);
    let mut chars = src.chars().peekable();
    let mut in_quotes = false;
    let mut quoted = false;
    let mut row_has_content = false;
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    col += 1;
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
            if c == '\n' {
                line += 1;
                col = 0;
            }
            col += 1;
            continue;
        }
        match c {
            '"' if cur.is_empty() && !quoted => {
                in_quotes = true;
                quoted = true;
                row_has_content = true;
            }
            '"' => return Err((line, col, "unexpected quote inside unquoted field".into())),
            ',' => {
                row.push(Cell {
                    text: std::mem::take(&mut cur),
                    line: cell_line,
                    col: cell_col,
                });
                quoted = false;
                row_has_content = true;
                cell_line = line;
                cell_col = col + 1;
            }
            '\r' => {}
            '\n' => {
                if row_has_content || !cur.is_empty() {
                    row.push(Cell {
                        text: std::mem::take(&mut cur),
                        line: cell_line,
                        col: cell_col,
                    });
                    rows.push(std::mem::take(&mut row));
                }
                quoted = false;
                row_has_content = false;
                line += 1;
                col = 0;
                cell_line = line;
                cell_col = 1;
            }
            _ => {
                if quoted {
                    return Err((line, col, "text after closing quote".into()));
                }
                cur.push(c);
                row_has_content = true;
            }
        }
        col += 1;
    }
    if in_quotes {
        return Err((cell_line, cell_col, "unterminated quoted field".into()));
    }
    if row_has_content || !cur.is_empty() {
        row.push(Cell {
            text: cur,
            line: cell_line,
            col: cell_col,
        });
        rows.push(row);
    }
    Ok(rows)
}

/// Result of converting one sheet.
#[derive(Debug, Default)]
pub struct Converted {
    pub rows: Vec<Json>,
    /// CSV line of each output row.
    pub lines: Vec<u32>,
    /// Extracted localization strings: key → designer text.
    pub loc: BTreeMap<String, String>,
    pub diags: Vec<Diagnostic>,
    /// Lines that had coercion errors (used to de-duplicate later checks).
    pub bad_lines: Vec<u32>,
}

fn coerce(ty: FieldType, f: &FieldSpec, text: &str) -> Result<Json, String> {
    let t = text.trim();
    match ty {
        FieldType::String | FieldType::Ref | FieldType::Loc => Ok(Json::String(t.to_string())),
        FieldType::Int => t
            .replace('_', "")
            .parse::<i64>()
            .map(Json::from)
            .map_err(|_| format!("'{t}' is not an integer")),
        FieldType::Float => {
            let v = t
                .trim_end_matches('%')
                .parse::<f64>()
                .map_err(|_| format!("'{t}' is not a number"))?;
            let v = if t.ends_with('%') { v / 100.0 } else { v };
            serde_json::Number::from_f64(v)
                .map(Json::Number)
                .ok_or_else(|| format!("'{t}' is not finite"))
        }
        FieldType::Bool => match t.to_ascii_lowercase().as_str() {
            "true" | "yes" | "y" | "1" | "x" => Ok(Json::Bool(true)),
            "false" | "no" | "n" | "0" | "-" => Ok(Json::Bool(false)),
            _ => Err(format!("'{t}' is not a boolean (true/false/yes/no/1/0/x)")),
        },
        FieldType::Enum => f
            .values
            .iter()
            .find(|v| v.eq_ignore_ascii_case(t))
            .map(|v| Json::String(v.clone()))
            .ok_or_else(|| format!("'{t}' is not one of {:?}", f.values)),
        FieldType::List => Err("nested lists are not supported".into()),
    }
}

/// Convert parsed CSV rows of `table` using `schema`. The first row is the
/// header. Localized (`loc`) cells are replaced by generated keys
/// `<table>.<rowkey>.<field>` and their text collected in `loc`.
pub fn convert(
    schema: &Schema,
    table: &str,
    file: &str,
    rows: &[Vec<Cell>],
    list_sep: char,
) -> Converted {
    let mut out = Converted::default();
    let Some(spec) = schema.tables.get(table) else {
        out.diags.push(Diagnostic::error(
            file,
            1,
            1,
            "unknown-table",
            format!("schema has no table '{table}'"),
        ));
        return out;
    };
    let Some(header) = rows.first() else {
        out.diags.push(Diagnostic::error(
            file,
            1,
            1,
            "empty",
            "CSV has no header row",
        ));
        return out;
    };
    let mut cols: Vec<Option<(&String, &FieldSpec)>> = Vec::new();
    let mut seen = HashMap::new();
    for h in header {
        let name = h.text.trim();
        match spec.fields.get_key_value(name) {
            Some(kv) => {
                if seen.insert(name.to_string(), ()).is_some() {
                    out.diags.push(Diagnostic::error(
                        file,
                        h.line,
                        h.col,
                        "header",
                        format!("duplicate column '{name}'"),
                    ));
                }
                cols.push(Some(kv));
            }
            None if name.starts_with('#') || name.is_empty() => cols.push(None), // designer note column
            None => {
                let hint = crate::diag::suggest(name, spec.fields.keys().map(String::as_str))
                    .map(|s| format!(" (did you mean '{s}'?)"))
                    .unwrap_or_default();
                out.diags.push(Diagnostic::error(
                    file,
                    h.line,
                    h.col,
                    "header",
                    format!("column '{name}' is not a field of '{table}'{hint}"),
                ));
                cols.push(None);
            }
        }
    }
    for (fname, f) in &spec.fields {
        if (f.required || *fname == spec.key) && !seen.contains_key(fname) {
            out.diags.push(Diagnostic::error(
                file,
                1,
                1,
                "header",
                format!("required column '{fname}' is missing"),
            ));
        }
    }
    for row in &rows[1..] {
        let line = row[0].line;
        if row.len() > cols.len() {
            let c = &row[cols.len()];
            out.diags.push(Diagnostic::error(
                file,
                c.line,
                c.col,
                "shape",
                format!("row has {} cells but header has {}", row.len(), cols.len()),
            ));
        }
        let mut obj = Map::new();
        let mut bad = false;
        let mut locs: Vec<(String, String)> = Vec::new();
        for (cell, col) in row.iter().zip(&cols) {
            let Some((fname, f)) = col else { continue };
            if cell.text.trim().is_empty() {
                continue;
            }
            let value = if f.ty == FieldType::List {
                let elem = f.item.unwrap_or(FieldType::String);
                let parts: Result<Vec<Json>, String> = cell
                    .text
                    .split(list_sep)
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(|p| coerce(elem, f, p))
                    .collect();
                parts.map(Json::Array)
            } else if f.ty == FieldType::Loc {
                locs.push(((*fname).clone(), cell.text.trim().to_string()));
                continue;
            } else {
                coerce(f.ty, f, &cell.text)
            };
            match value {
                Ok(v) => {
                    obj.insert((*fname).clone(), v);
                }
                Err(m) => {
                    bad = true;
                    out.diags.push(Diagnostic::error(
                        file,
                        cell.line,
                        cell.col,
                        "coerce",
                        format!("{fname}: {m}"),
                    ));
                }
            }
        }
        let key = obj
            .get(&spec.key)
            .map(crate::schema::key_string)
            .unwrap_or_else(|| format!("row{line}"));
        for (fname, text) in locs {
            let lk = format!("{table}.{}.{fname}", sanitize(&key));
            obj.insert(fname, Json::String(lk.clone()));
            out.loc.insert(lk, text);
        }
        if bad {
            out.bad_lines.push(line);
        }
        out.rows.push(Json::Object(obj));
        out.lines.push(line);
    }
    out
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// Compact binary table container ("GDTB" v1): an interned string pool
/// followed by tagged values. Little-endian throughout.
pub fn encode_binary(tables: &BTreeMap<String, Vec<Json>>) -> Vec<u8> {
    let mut pool: Vec<String> = Vec::new();
    let mut index: HashMap<String, u32> = HashMap::new();
    let mut body = Vec::new();
    let mut intern = |s: &str, pool: &mut Vec<String>| -> u32 {
        if let Some(&i) = index.get(s) {
            return i;
        }
        let i = pool.len() as u32;
        pool.push(s.to_string());
        index.insert(s.to_string(), i);
        i
    };
    fn val(
        v: &Json,
        body: &mut Vec<u8>,
        pool: &mut Vec<String>,
        intern: &mut dyn FnMut(&str, &mut Vec<String>) -> u32,
    ) {
        match v {
            Json::Null => body.push(0),
            Json::Bool(b) => body.extend([1, u8::from(*b)]),
            Json::Number(n) => {
                body.push(2);
                body.extend(n.as_f64().unwrap_or(0.0).to_le_bytes());
            }
            Json::String(s) => {
                body.push(3);
                body.extend(intern(s, pool).to_le_bytes());
            }
            Json::Array(a) => {
                body.push(4);
                body.extend((a.len() as u32).to_le_bytes());
                for x in a {
                    val(x, body, pool, intern);
                }
            }
            Json::Object(m) => {
                body.push(5);
                body.extend((m.len() as u32).to_le_bytes());
                for (k, x) in m {
                    body.extend(intern(k, pool).to_le_bytes());
                    val(x, body, pool, intern);
                }
            }
        }
    }
    body.extend((tables.len() as u32).to_le_bytes());
    for (name, rows) in tables {
        let n = intern(name, &mut pool);
        body.extend(n.to_le_bytes());
        val(
            &Json::Array(rows.clone()),
            &mut body,
            &mut pool,
            &mut intern,
        );
    }
    let mut out = b"GDTB".to_vec();
    out.extend(1u32.to_le_bytes());
    out.extend((pool.len() as u32).to_le_bytes());
    for s in &pool {
        out.extend((s.len() as u32).to_le_bytes());
        out.extend(s.as_bytes());
    }
    out.extend(body);
    out
}

/// Decode a "GDTB" container (used for round-trip verification).
pub fn decode_binary(b: &[u8]) -> Result<BTreeMap<String, Json>, String> {
    struct R<'a> {
        b: &'a [u8],
        i: usize,
    }
    impl R<'_> {
        fn take(&mut self, n: usize) -> Result<&[u8], String> {
            let s = self
                .b
                .get(self.i..self.i + n)
                .ok_or("truncated binary table")?;
            self.i += n;
            Ok(s)
        }
        fn u32(&mut self) -> Result<u32, String> {
            Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
        }
    }
    fn val(r: &mut R, pool: &[String], depth: u32) -> Result<Json, String> {
        if depth > 64 {
            return Err("nesting too deep".into());
        }
        let s = |r: &mut R| -> Result<String, String> {
            let i = r.u32()? as usize;
            pool.get(i)
                .cloned()
                .ok_or_else(|| "bad string index".to_string())
        };
        Ok(match r.take(1)?[0] {
            0 => Json::Null,
            1 => Json::Bool(r.take(1)?[0] != 0),
            2 => {
                let f = f64::from_le_bytes(r.take(8)?.try_into().unwrap());
                serde_json::Number::from_f64(f)
                    .map(Json::Number)
                    .unwrap_or(Json::Null)
            }
            3 => Json::String(s(r)?),
            4 => {
                let n = r.u32()?;
                let mut v = Vec::new();
                for _ in 0..n {
                    v.push(val(r, pool, depth + 1)?);
                }
                Json::Array(v)
            }
            5 => {
                let n = r.u32()?;
                let mut m = Map::new();
                for _ in 0..n {
                    let k = s(r)?;
                    m.insert(k, val(r, pool, depth + 1)?);
                }
                Json::Object(m)
            }
            t => return Err(format!("bad tag {t}")),
        })
    }
    let mut r = R { b, i: 0 };
    if r.take(4)? != b"GDTB" {
        return Err("not a GDTB file".into());
    }
    if r.u32()? != 1 {
        return Err("unsupported version".into());
    }
    let n = r.u32()? as usize;
    let mut pool = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let len = r.u32()? as usize;
        pool.push(String::from_utf8(r.take(len)?.to_vec()).map_err(|_| "bad utf8")?);
    }
    let nt = r.u32()?;
    let mut out = BTreeMap::new();
    for _ in 0..nt {
        let name = pool
            .get(r.u32()? as usize)
            .cloned()
            .ok_or("bad table name")?;
        out.insert(name, val(&mut r, &pool, 0)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quoted_csv() {
        let rows =
            parse_csv("a,b\n\"x, y\",\"he said \"\"hi\"\"\"\n\n1,\"multi\nline\"\n").unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1][0].text, "x, y");
        assert_eq!(rows[1][1].text, "he said \"hi\"");
        assert_eq!((rows[1][1].line, rows[1][1].col), (2, 8));
        assert_eq!(rows[2][1].text, "multi\nline");
        assert!(parse_csv("a,\"b\n").is_err());
    }

    #[test]
    fn converts_with_coercion_errors_and_loc() {
        let schema = Schema::parse(
            "s",
            "[tables.t]\nkey = \"id\"\n[tables.t.fields]\nid = { type = \"string\" }\nname = { type = \"loc\" }\nn = { type = \"int\" }\nok = { type = \"bool\" }\nk = { type = \"enum\", values = [\"Fire\"] }\nl = { type = \"list\", item = \"int\" }\n",
        )
        .unwrap();
        let rows = parse_csv(
            "id,name,n,ok,k,l,# note\nA-1,Big Sword,5,yes,fire,1|2,x\nb,Shield,five,maybe,Fire,3\n",
        )
        .unwrap();
        let c = convert(&schema, "t", "t.csv", &rows, '|');
        assert_eq!(c.rows[0]["k"], "Fire");
        assert_eq!(c.rows[0]["l"], serde_json::json!([1, 2]));
        assert_eq!(c.rows[0]["name"], "t.a_1.name");
        assert_eq!(c.loc["t.a_1.name"], "Big Sword");
        assert_eq!(c.diags.len(), 2);
        assert_eq!((c.diags[0].line, c.diags[0].col), (3, 10));
    }

    #[test]
    fn binary_round_trips() {
        let mut t = BTreeMap::new();
        t.insert(
            "items".to_string(),
            vec![serde_json::json!({"id": "a", "n": 1.5, "l": [true, null]})],
        );
        let bin = encode_binary(&t);
        let back = decode_binary(&bin).unwrap();
        assert_eq!(
            back["items"],
            serde_json::json!([{"id": "a", "n": 1.5, "l": [true, null]}])
        );
        assert!(decode_binary(&bin[..bin.len() - 3]).is_err());
    }
}
