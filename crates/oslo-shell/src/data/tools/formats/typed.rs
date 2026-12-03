//! Lossless typed TSV with `!type` header and J8-style string/byte escaping.

use crate::data::{Record, Val};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColType {
    Null,
    Bool,
    Int,
    Float,
    Str,
    Bytes,
    Size,
    Duration,
    Time,
    Error,
    Any,
}

impl ColType {
    fn tag(self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Float => "float",
            Self::Str => "str",
            Self::Bytes => "bytes",
            Self::Size => "size",
            Self::Duration => "duration",
            Self::Time => "time",
            Self::Error => "error",
            Self::Any => "any",
        }
    }

    fn parse(tag: &str) -> Result<Self, String> {
        match tag {
            "null" => Ok(Self::Null),
            "bool" => Ok(Self::Bool),
            "int" => Ok(Self::Int),
            "float" => Ok(Self::Float),
            "str" => Ok(Self::Str),
            "bytes" => Ok(Self::Bytes),
            "size" => Ok(Self::Size),
            "duration" => Ok(Self::Duration),
            "time" => Ok(Self::Time),
            "error" => Ok(Self::Error),
            "any" => Ok(Self::Any),
            other => Err(format!("unknown typed-tsv column type `{other}`")),
        }
    }

    fn of(val: &Val) -> Self {
        match val {
            Val::Null => Self::Null,
            Val::Bool(_) => Self::Bool,
            Val::Int(_) => Self::Int,
            Val::Float(_) => Self::Float,
            Val::Str(_) => Self::Str,
            Val::Bytes(_) => Self::Bytes,
            Val::Size(_) => Self::Size,
            Val::Duration(_) => Self::Duration,
            Val::Time(_) => Self::Time,
            Val::Error(_) => Self::Error,
            Val::List(_) | Val::Record(_) => Self::Any,
        }
    }

    fn merge(self, next: Self) -> Self {
        match (self, next) {
            (Self::Null, other) | (other, Self::Null) => other,
            (a, b) if a == b => a,
            _ => Self::Any,
        }
    }
}

/// Whether `input` begins with a typed-TSV header (`cols\n!type\t...`).
pub fn is_typed_tsv(input: &str) -> bool {
    let mut lines = input.lines();
    let Some(_) = lines.next() else {
        return false;
    };
    lines
        .next()
        .is_some_and(|line| line == "!type" || line.starts_with("!type\t"))
}

/// Render `rows` as lossless typed TSV with a `!type` header and J8 escapes.
pub fn to_typed_tsv(rows: &[Record]) -> String {
    let columns = Val::table(rows.to_vec()).columns();
    if columns.is_empty() {
        return String::new();
    }
    let mut types = vec![ColType::Null; columns.len()];
    for row in rows {
        for (idx, col) in columns.iter().enumerate() {
            if let Some(val) = row.get(col) {
                types[idx] = types[idx].merge(ColType::of(val));
            }
        }
    }

    let mut out = String::new();
    let header: Vec<String> = columns.iter().map(|c| encode_str(c)).collect();
    out.push_str(&header.join("\t"));
    out.push('\n');

    out.push_str("!type");
    for ty in &types {
        out.push('\t');
        out.push_str(ty.tag());
    }
    out.push('\n');

    for row in rows {
        let cells: Vec<String> = columns
            .iter()
            .enumerate()
            .map(|(idx, col)| {
                let val = row.get(col).unwrap_or(&Val::Null);
                encode_cell(val, types[idx])
            })
            .collect();
        out.push_str(&cells.join("\t"));
        out.push('\n');
    }
    out
}

/// Parse a typed TSV document back into typed `Record` values.
pub fn from_typed_tsv(input: &str) -> Result<Vec<Record>, String> {
    let mut lines = input.split('\n');
    let Some(header_line) = lines.next() else {
        return Ok(Vec::new());
    };
    let header_line = header_line.strip_suffix('\r').unwrap_or(header_line);
    let columns: Vec<String> = header_line
        .split('\t')
        .map(decode_str)
        .collect::<Result<_, _>>()?;

    let Some(type_line) = lines.next() else {
        return Err("missing !type header row".to_string());
    };
    let type_line = type_line.strip_suffix('\r').unwrap_or(type_line);
    let type_fields: Vec<&str> = type_line.split('\t').collect();
    if type_fields.first().copied() != Some("!type") {
        return Err("expected !type header on line 2".to_string());
    }
    if type_fields.len() != columns.len() + 1 {
        return Err(format!(
            "!type header has {} types for {} columns",
            type_fields.len().saturating_sub(1),
            columns.len()
        ));
    }
    let types: Vec<ColType> = type_fields[1..]
        .iter()
        .map(|tag| ColType::parse(tag))
        .collect::<Result<_, _>>()?;

    let mut rows = Vec::new();
    for raw_line in lines {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        let mut record = Record::new();
        for (idx, col) in columns.iter().enumerate() {
            let val = match fields.get(idx) {
                Some(cell) => decode_cell(cell, types[idx])?,
                None => Val::Null,
            };
            record.set(col, val);
        }
        rows.push(record);
    }
    Ok(rows)
}

fn encode_cell(val: &Val, col_type: ColType) -> String {
    if matches!(val, Val::Null) {
        return "\\N".to_string();
    }
    if col_type != ColType::Any && ColType::of(val) == col_type {
        return match val {
            Val::Bool(b) => b.to_string(),
            Val::Int(i) => i.to_string(),
            Val::Float(f) => f.to_string(),
            Val::Str(s) => encode_str(s),
            Val::Bytes(b) => encode_bytes(b),
            Val::Size(n) => n.to_string(),
            Val::Duration(n) | Val::Time(n) => n.to_string(),
            Val::Error(msg) => encode_str(msg),
            _ => "\\N".to_string(),
        };
    }
    match val {
        Val::Null => "\\N".to_string(),
        Val::Bool(b) => format!("bool:{b}"),
        Val::Int(i) => format!("int:{i}"),
        Val::Float(f) => format!("float:{f}"),
        Val::Str(s) => encode_j8_quoted(s),
        Val::Bytes(b) => encode_bytes(b),
        Val::Size(n) => format!("size:{n}"),
        Val::Duration(n) => format!("duration:{n}"),
        Val::Time(n) => format!("time:{n}"),
        Val::Error(msg) => format!("error:{}", encode_j8_quoted(msg)),
        Val::List(_) | Val::Record(_) => format!("json:{}", encode_json_val(val)),
    }
}

fn decode_cell(cell: &str, col_type: ColType) -> Result<Val, String> {
    if cell == "\\N" {
        return Ok(Val::Null);
    }
    match col_type {
        ColType::Null => Ok(Val::Null),
        ColType::Bool => match cell {
            "true" => Ok(Val::Bool(true)),
            "false" => Ok(Val::Bool(false)),
            other => Err(format!("invalid bool `{other}`")),
        },
        ColType::Int => cell
            .parse::<i64>()
            .map(Val::Int)
            .map_err(|_| format!("invalid int `{cell}`")),
        ColType::Float => cell
            .parse::<f64>()
            .map(Val::Float)
            .map_err(|_| format!("invalid float `{cell}`")),
        ColType::Str => decode_str(cell).map(Val::Str),
        ColType::Bytes => decode_bytes(cell).map(Val::Bytes),
        ColType::Size => cell
            .parse::<u64>()
            .map(Val::Size)
            .map_err(|_| format!("invalid size `{cell}`")),
        ColType::Duration => cell
            .parse::<i64>()
            .map(Val::Duration)
            .map_err(|_| format!("invalid duration `{cell}`")),
        ColType::Time => cell
            .parse::<i64>()
            .map(Val::Time)
            .map_err(|_| format!("invalid time `{cell}`")),
        ColType::Error => decode_str(cell).map(Val::Error),
        ColType::Any => decode_any(cell),
    }
}

fn decode_any(cell: &str) -> Result<Val, String> {
    if cell.starts_with("b'") {
        return decode_bytes(cell).map(Val::Bytes);
    }
    if cell.starts_with('"') {
        return decode_j8_quoted(cell).map(Val::Str);
    }
    if let Some(rest) = cell.strip_prefix("bool:") {
        return decode_cell(rest, ColType::Bool);
    }
    if let Some(rest) = cell.strip_prefix("int:") {
        return decode_cell(rest, ColType::Int);
    }
    if let Some(rest) = cell.strip_prefix("float:") {
        return decode_cell(rest, ColType::Float);
    }
    if let Some(rest) = cell.strip_prefix("size:") {
        return decode_cell(rest, ColType::Size);
    }
    if let Some(rest) = cell.strip_prefix("duration:") {
        return decode_cell(rest, ColType::Duration);
    }
    if let Some(rest) = cell.strip_prefix("time:") {
        return decode_cell(rest, ColType::Time);
    }
    if let Some(rest) = cell.strip_prefix("error:") {
        return decode_j8_quoted(rest).map(Val::Error);
    }
    if let Some(rest) = cell.strip_prefix("json:") {
        let parsed: serde_json::Value =
            serde_json::from_str(rest).map_err(|e| format!("invalid json cell: {e}"))?;
        return Ok(json_to_val(&parsed));
    }
    decode_str(cell).map(Val::Str)
}

fn needs_quoting(s: &str) -> bool {
    s == "\\N"
        || s.starts_with('"')
        || s.starts_with("b'")
        || s.chars()
            .any(|c| matches!(c, '\t' | '\n' | '\r' | '\\' | '"') || c.is_control())
}

fn encode_str(s: &str) -> String {
    if needs_quoting(s) {
        encode_j8_quoted(s)
    } else {
        s.to_string()
    }
}

fn encode_j8_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn decode_str(cell: &str) -> Result<String, String> {
    if cell.starts_with('"') {
        decode_j8_quoted(cell)
    } else {
        Ok(cell.to_string())
    }
}

fn decode_j8_quoted(cell: &str) -> Result<String, String> {
    let inner = cell
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .ok_or_else(|| format!("unterminated quoted cell `{cell}`"))?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('u') => {
                if chars.next() != Some('{') {
                    return Err("expected `{` after \\u".to_string());
                }
                let mut hex = String::new();
                for c in chars.by_ref() {
                    if c == '}' {
                        break;
                    }
                    hex.push(c);
                }
                let code = u32::from_str_radix(&hex, 16)
                    .map_err(|_| format!("invalid \\u{{{hex}}} escape"))?;
                let ch = char::from_u32(code)
                    .ok_or_else(|| format!("invalid unicode scalar U+{code:X}"))?;
                out.push(ch);
            }
            Some(other) => return Err(format!("unknown escape `\\{other}`")),
            None => return Err("trailing backslash in quoted cell".to_string()),
        }
    }
    Ok(out)
}

/// J8 byte literal: `b'...'` with `\yXX` escapes for arbitrary non-UTF-8 and control bytes.
fn encode_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() + 3);
    out.push_str("b'");
    for &b in bytes {
        match b {
            b'\\' => out.push_str("\\\\"),
            b'\'' => out.push_str("\\'"),
            b'\t' => out.push_str("\\t"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            0x20..=0x7e => out.push(b as char),
            other => out.push_str(&format!("\\y{other:02x}")),
        }
    }
    out.push('\'');
    out
}

fn decode_bytes(cell: &str) -> Result<Vec<u8>, String> {
    let inner = cell
        .strip_prefix("b'")
        .and_then(|s| s.strip_suffix('\''))
        .ok_or_else(|| format!("invalid byte literal `{cell}`"))?;
    let mut out = Vec::with_capacity(inner.len());
    let mut bytes = inner.bytes();
    while let Some(b) = bytes.next() {
        if b != b'\\' {
            out.push(b);
            continue;
        }
        match bytes.next() {
            Some(b'\\') => out.push(b'\\'),
            Some(b'\'') => out.push(b'\''),
            Some(b't') => out.push(b'\t'),
            Some(b'n') => out.push(b'\n'),
            Some(b'r') => out.push(b'\r'),
            Some(b'y') => {
                let (Some(hi), Some(lo)) = (bytes.next(), bytes.next()) else {
                    return Err("truncated \\yXX byte escape".to_string());
                };
                let hex = [hi, lo];
                let s = std::str::from_utf8(&hex)
                    .map_err(|_| "invalid hex in \\yXX escape".to_string())?;
                let val =
                    u8::from_str_radix(s, 16).map_err(|_| format!("invalid hex byte `\\y{s}`"))?;
                out.push(val);
            }
            Some(other) => return Err(format!("unknown byte escape `\\{}`", other as char)),
            None => return Err("trailing backslash in byte literal".to_string()),
        }
    }
    Ok(out)
}

fn encode_json_val(val: &Val) -> String {
    serde_json::to_string(&val_to_json(val)).unwrap_or_else(|_| "null".to_string())
}

fn val_to_json(val: &Val) -> serde_json::Value {
    match val {
        Val::Null => serde_json::Value::Null,
        Val::Bool(b) => serde_json::Value::Bool(*b),
        Val::Int(i) => serde_json::json!(i),
        Val::Float(f) => serde_json::json!(f),
        Val::Str(s) => serde_json::Value::String(s.clone()),
        Val::Bytes(b) => serde_json::Value::String(encode_bytes(b)),
        Val::Size(n) => serde_json::json!(n),
        Val::Duration(n) | Val::Time(n) => serde_json::json!(n),
        Val::Error(m) => serde_json::json!({ "error": m }),
        Val::List(items) => serde_json::Value::Array(items.iter().map(val_to_json).collect()),
        Val::Record(rec) => {
            let mut map = serde_json::Map::new();
            for (k, v) in rec.columns().iter().zip(rec.values()) {
                map.insert(k.clone(), val_to_json(v));
            }
            serde_json::Value::Object(map)
        }
    }
}

fn json_to_val(val: &serde_json::Value) -> Val {
    match val {
        serde_json::Value::Null => Val::Null,
        serde_json::Value::Bool(b) => Val::Bool(*b),
        serde_json::Value::Number(n) => n
            .as_i64()
            .map(Val::Int)
            .or_else(|| n.as_f64().map(Val::Float))
            .unwrap_or(Val::Null),
        serde_json::Value::String(s) => Val::Str(s.clone()),
        serde_json::Value::Array(items) => Val::List(items.iter().map(json_to_val).collect()),
        serde_json::Value::Object(map) => {
            let mut rec = Record::new();
            for (k, v) in map {
                rec.set(k, json_to_val(v));
            }
            Val::Record(rec)
        }
    }
}
