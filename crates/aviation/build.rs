//! Turns the FANS-1/A CPDLC schema into static tables, so decoding a message never parses
//! JSON, allocates a table or takes a lock.

use std::error::Error;
use std::fmt::Write as _;
use std::path::PathBuf;

use serde_json::{Map, Value};

const SCHEMA: &str = "src/cpdlc/fans/schema.json";

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed={SCHEMA}");
    let schema: Value = serde_json::from_str(&std::fs::read_to_string(SCHEMA)?)?;
    let mut out = String::new();
    write_labels(&mut out, object(&schema, "labels")?)?;
    write_types(&mut out, object(&schema, "types")?)?;
    let path = PathBuf::from(std::env::var("OUT_DIR")?).join("fans_schema.rs");
    std::fs::write(path, out)?;
    Ok(())
}

fn object<'a>(v: &'a Value, key: &str) -> Result<&'a Map<String, Value>, Box<dyn Error>> {
    v[key]
        .as_object()
        .ok_or_else(|| format!("schema has no {key}").into())
}

fn text(v: &Value) -> Result<&str, Box<dyn Error>> {
    v.as_str()
        .ok_or_else(|| format!("{v} is not a string").into())
}

fn list(v: &Value) -> Result<&Vec<Value>, Box<dyn Error>> {
    v.as_array()
        .ok_or_else(|| format!("{v} is not a list").into())
}

fn option<T: std::fmt::Debug>(v: Option<T>) -> String {
    v.map_or_else(|| "None".to_owned(), |x| format!("Some({x:?})"))
}

fn write_labels(out: &mut String, labels: &Map<String, Value>) -> Result<(), Box<dyn Error>> {
    let mut sorted: Vec<(&String, &str)> = labels
        .iter()
        .map(|(k, v)| text(v).map(|t| (k, t)))
        .collect::<Result<_, _>>()?;
    sorted.sort_unstable();
    writeln!(out, "static LABELS: &[(&str, &str)] = &[")?;
    for (tag, label) in sorted {
        writeln!(out, "    ({tag:?}, {label:?}),")?;
    }
    writeln!(out, "];")?;
    Ok(())
}

fn write_types(out: &mut String, types: &Map<String, Value>) -> Result<(), Box<dyn Error>> {
    let mut names: Vec<&String> = types.keys().collect();
    names.sort_unstable();
    writeln!(out, "static TYPES: &[(&str, TypeDef)] = &[")?;
    for name in names {
        let t = &types[name];
        writeln!(
            out,
            "    ({name:?}, TypeDef {{ ty: {}, fmt: {} }}),",
            ty(t)?,
            fmt(&t["fmt"])
        )?;
    }
    writeln!(out, "];")?;
    Ok(())
}

fn fmt(f: &Value) -> String {
    format!(
        "Fmt {{ label: {}, unit: {}, scale: {:?}, decimals: {}, formatter: {} }}",
        option(f["label"].as_str()),
        option(f["unit"].as_str()),
        f["scale"].as_f64().unwrap_or(1.0),
        f["decimals"].as_u64().unwrap_or(0),
        option(f["as"].as_str()),
    )
}

fn int(t: &Value, key: &str) -> i64 {
    t[key].as_i64().unwrap_or(0)
}

fn ty(t: &Value) -> Result<String, Box<dyn Error>> {
    Ok(match text(&t["k"])? {
        "int" => format!(
            "Ty::Int {{ lb: {}, bits: {}, ub: {} }}",
            int(t, "lb"),
            int(t, "bits"),
            option(t["ub"].as_i64())
        ),
        "bool" => "Ty::Bool".to_owned(),
        "null" => "Ty::Null".to_owned(),
        "enum" => {
            let values = list(&t["values"])?
                .iter()
                .map(|v| text(v).map(|s| format!("{s:?}")))
                .collect::<Result<Vec<_>, _>>()?;
            format!(
                "Ty::Enum {{ bits: {}, values: &[{}] }}",
                int(t, "bits"),
                values.join(", ")
            )
        }
        "str" => format!(
            "Ty::Str {{ lb: {}, len_bits: {}, char_bits: {}, alphabet: {}, ub: {} }}",
            int(t, "lb"),
            int(t, "lenBits"),
            int(t, "charBits"),
            t["alphabet"].as_str().map_or_else(
                || "None".to_owned(),
                |a| format!("Some(&{:?})", a.chars().collect::<Vec<_>>())
            ),
            option(t["ub"].as_u64())
        ),
        "seq" => {
            let members = list(&t["m"])?
                .iter()
                .map(|m| {
                    Ok(format!(
                        "Member {{ name: {:?}, ty: {:?}, optional: {} }}",
                        text(&m[0])?,
                        text(&m[1])?,
                        m.get(2).is_some()
                    ))
                })
                .collect::<Result<Vec<_>, Box<dyn Error>>>()?;
            format!("Ty::Seq(&[{}])", members.join(", "))
        }
        "choice" => {
            let alts = list(&t["m"])?
                .iter()
                .map(|m| Ok(format!("({:?}, {:?})", text(&m[0])?, text(&m[1])?)))
                .collect::<Result<Vec<_>, Box<dyn Error>>>()?;
            format!(
                "Ty::Choice {{ bits: {}, alts: &[{}] }}",
                int(t, "bits"),
                alts.join(", ")
            )
        }
        "seqof" => format!(
            "Ty::SeqOf {{ lb: {}, len_bits: {}, ub: {}, of: {:?} }}",
            int(t, "lb"),
            int(t, "lenBits"),
            option(t["ub"].as_u64()),
            text(&t["of"])?
        ),
        "alias" => format!("Ty::Alias({:?})", text(&t["of"])?),
        k => return Err(format!("unknown kind {k}").into()),
    })
}
