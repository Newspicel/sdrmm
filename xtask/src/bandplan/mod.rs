use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use sha2::{Digest, Sha256};

mod bnetza;
mod cept;
mod fcc;
mod ofcom;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub(crate) struct Row {
    pub start_hz: f64,
    pub stop_hz: f64,
    pub service: &'static str,
    pub name: String,
    #[serde(skip_serializing_if = "is_true")]
    pub primary: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_step_hz: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub provisions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct Provision {
    pub id: String,
    pub text: String,
}

pub(crate) struct Import {
    pub target: &'static Target,
    pub rows: Vec<Row>,
    pub provisions: Vec<Provision>,
}

impl Import {
    pub(crate) fn new(target: &'static Target, rows: Vec<Row>) -> Self {
        Self {
            target,
            rows,
            provisions: Vec::new(),
        }
    }
}

impl Row {
    pub(crate) fn new(start_hz: f64, stop_hz: f64, service: &'static str, name: String) -> Self {
        Self {
            start_hz,
            stop_hz,
            service,
            name,
            primary: true,
            reference: None,
            channel_step_hz: None,
            notes: None,
            provisions: Vec::new(),
        }
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_if signature"
)]
fn is_true(value: &bool) -> bool {
    *value
}

struct Source {
    generator: &'static str,
    url: &'static str,
    file: &'static str,
    kind: Kind,
}

enum Kind {
    PdfLayout,
    PdfBbox,
    Text,
}

static SOURCES: &[Source] = &[
    Source {
        generator: "ofcom",
        url: "https://static.ofcom.org.uk/static/spectrum/data/fatMapping.json",
        file: "ofcom-fat.json",
        kind: Kind::Text,
    },
    Source {
        generator: "bnetza",
        url: "https://data.bundesnetzagentur.de/Bundesnetzagentur/SharedDocs/Downloads/DE/\
               Sachgebiete/Telekommunikation/Unternehmen_Institutionen/Frequenzen/\
               202608_Frequenzplan.pdf",
        file: "bnetza-frequenzplan-202608.pdf",
        kind: Kind::PdfLayout,
    },
    Source {
        generator: "cept",
        url: "https://efis.cept.org/reports/ReportDownloader?reportid=3",
        file: "cept-eca.csv",
        kind: Kind::Text,
    },
    Source {
        generator: "fcc",
        url: "https://transition.fcc.gov/oet/spectrum/table/fcctable.pdf",
        file: "fcc-table.pdf",
        kind: Kind::PdfBbox,
    },
];

pub(crate) struct Target {
    pub id: &'static str,
    pub name: &'static str,
    pub authority: &'static str,
    pub kind: &'static str,
}

pub(crate) fn run(root: &Path, offline: bool) -> Result<()> {
    let cache = root.join("target/bandplan-cache");
    fs::create_dir_all(&cache).context("bandplan cache")?;
    let out = root.join("crates/server/data/bandplan");
    let poppler = poppler_version();

    for source in SOURCES {
        let path = cache.join(source.file);
        if !path.exists() {
            if offline {
                bail!(
                    "--offline but {} is not cached; run once without it",
                    path.display()
                );
            }
            fetch_whole(&path, |part| fetch(source, part))?;
        }
        let bytes = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
        let digest = sha256(&bytes);
        let text = match source.kind {
            Kind::PdfLayout => pdftotext(&path, &["-layout"])?,
            Kind::PdfBbox => pdftotext(&path, &["-bbox-layout"])?,
            Kind::Text => String::from_utf8_lossy(&bytes).into_owned(),
        };

        let layers = match source.generator {
            "ofcom" => vec![Import::new(ofcom::TARGET, ofcom::parse(&text)?)],
            "bnetza" => bnetza::parse(&text, &pdftotext(&path, &["-layout", "-fixed", "2"])?)?,
            "cept" => vec![Import::new(cept::TARGET, cept::parse(&text)?)],
            "fcc" => fcc::parse(&text)?
                .into_iter()
                .map(|(target, rows)| Import::new(target, rows))
                .collect(),
            other => bail!("no importer named {other}"),
        };

        for layer in layers {
            let path = out.join(format!("{}.json", layer.target.id));
            let version = match source.kind {
                Kind::PdfLayout | Kind::PdfBbox => poppler.as_deref(),
                Kind::Text => None,
            };
            write_layer(&path, source, &layer, &digest, version)?;
            println!(
                "{}: {} rows → {}",
                source.generator,
                layer.rows.len(),
                path.display()
            );
        }
    }
    println!(
        "bandplan: regenerated. Review the diff: a table that changed shape is news, not noise."
    );
    Ok(())
}

fn write_layer(
    path: &Path,
    source: &Source,
    layer: &Import,
    sha256: &str,
    poppler: Option<&str>,
) -> Result<()> {
    let target = layer.target;
    let mut provenance = serde_json::Map::new();
    provenance.insert("generator".into(), source.generator.into());
    provenance.insert("url".into(), source.url.into());
    provenance.insert("sha256".into(), sha256.into());
    if let Some(poppler) = poppler {
        provenance.insert("pdftotext".into(), poppler.into());
    }
    let doc = serde_json::json!({
        "id": target.id,
        "name": target.name,
        "authority": target.authority,
        "source": source.url,
        "kind": target.kind,
        "provenance": provenance,
        "provisions": layer.provisions,
        "entries": layer.rows,
    });
    fs::write(path, format!("{}\n", serde_json::to_string_pretty(&doc)?))
        .with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

/// Downloads into `<file>.part` and renames it over `to` only once `download` succeeds, so a
/// cut-off download is never taken for a cached source.
fn fetch_whole(to: &Path, download: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let part = part_path(to);
    download(&part)?;
    fs::rename(&part, to).with_context(|| format!("move {} into place", part.display()))
}

fn part_path(to: &Path) -> PathBuf {
    let mut name = to.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

fn fetch(source: &Source, to: &Path) -> Result<()> {
    println!("fetching {}", source.url);
    let status = curl(source.url, to, None)?;
    if status.success() {
        return Ok(());
    }
    if source.generator != "cept" {
        bail!("curl failed for {}", source.url);
    }

    let der = to.with_extension("ca.der");
    let pem = to.with_extension("ca.pem");
    let status = curl(
        "https://cacerts.digicert.com/RapidSSLTLSRSACAG1.crt",
        &der,
        None,
    )?;
    if !status.success() {
        bail!("curl failed for the EFIS TLS intermediate");
    }
    fs::write(&pem, pem_certificate(&fs::read(&der)?))?;
    let status = curl(source.url, to, Some(&pem))?;
    if !status.success() {
        bail!("curl failed for {}", source.url);
    }
    Ok(())
}

fn curl(url: &str, to: &Path, ca: Option<&Path>) -> Result<std::process::ExitStatus> {
    let mut command = Command::new("curl");
    command
        .args(["-fsSL", "--max-time", "600", "-o"])
        .arg(to)
        .arg(url);
    if let Some(ca) = ca {
        command.arg("--cacert").arg(ca);
    }
    command
        .status()
        .context("curl not found: it is how this fetches its sources")
}

fn pdftotext(path: &Path, mode: &[&str]) -> Result<String> {
    let out = Command::new("pdftotext")
        .args(mode)
        .arg(path)
        .arg("-")
        .output()
        .context(
            "pdftotext not found. It is poppler: `apt install poppler-utils` or \
             `brew install poppler`. Only the importers need it, not the build, not the server",
        )?;
    if !out.status.success() {
        bail!("pdftotext failed on {}", path.display());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn pem_certificate(der: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(der.len().div_ceil(3) * 4);
    for chunk in der.chunks(3) {
        let bits = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        encoded.push(char::from(ALPHABET[((bits >> 18) & 63) as usize]));
        encoded.push(char::from(ALPHABET[((bits >> 12) & 63) as usize]));
        encoded.push(if chunk.len() > 1 {
            char::from(ALPHABET[((bits >> 6) & 63) as usize])
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            char::from(ALPHABET[(bits & 63) as usize])
        } else {
            '='
        });
    }
    let body = encoded
        .as_bytes()
        .chunks(64)
        .map(|line| String::from_utf8_lossy(line))
        .collect::<Vec<_>>()
        .join("\n");
    format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n")
}

fn poppler_version() -> Option<String> {
    let out = Command::new("pdftotext").arg("-v").output().ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    text.lines().next().map(|line| line.trim().to_string())
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn service_of(
    name: &str,
    table: &[(&str, &str)],
    unmapped: &mut Vec<String>,
) -> &'static str {
    const CATEGORIES: [&str; 10] = [
        "amateur",
        "broadcast",
        "aeronautical",
        "maritime",
        "mobile",
        "satellite",
        "navigation",
        "science",
        "ism",
        "other",
    ];
    let haystack = name.to_lowercase();
    for (needle, category) in table {
        if haystack.contains(needle) {
            return CATEGORIES
                .iter()
                .find(|known| *known == category)
                .copied()
                .unwrap_or("other");
        }
    }
    if !unmapped.iter().any(|seen| seen == name) {
        unmapped.push(name.to_string());
    }
    "other"
}

pub(crate) fn report_unmapped(generator: &str, unmapped: &[String]) {
    if unmapped.is_empty() {
        return;
    }
    println!(
        "{generator}: {} service name(s) fell through to `other`: extend the mapping table:",
        unmapped.len()
    );
    for name in unmapped {
        println!("    {name}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_the_published_vectors() {
        assert_eq!(
            sha256(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn an_unmapped_service_falls_back_and_is_reported() {
        let table = [("maritime", "maritime")];
        let mut unmapped = Vec::new();
        assert_eq!(
            service_of("MARITIME MOBILE", &table, &mut unmapped),
            "maritime"
        );
        assert!(unmapped.is_empty());
        assert_eq!(
            service_of("QUANTUM TELEPATHY", &table, &mut unmapped),
            "other"
        );
        assert_eq!(unmapped, vec!["QUANTUM TELEPATHY"]);
        service_of("QUANTUM TELEPATHY", &table, &mut unmapped);
        assert_eq!(unmapped.len(), 1);
    }

    #[test]
    fn only_a_whole_download_reaches_the_cache() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cached = dir.path().join("source.csv");
        let cut_off = fetch_whole(&cached, |part| {
            fs::write(part, "half")?;
            bail!("curl failed")
        });
        assert!(cut_off.is_err());
        assert!(!cached.exists());

        fetch_whole(&cached, |part| fs::write(part, "whole").context("write"))?;
        assert_eq!(fs::read_to_string(&cached)?, "whole");
        assert!(!part_path(&cached).exists());
        Ok(())
    }

    #[test]
    fn der_certificate_is_wrapped_as_standard_pem() {
        assert_eq!(
            pem_certificate(b"abcde"),
            "-----BEGIN CERTIFICATE-----\nYWJjZGU=\n-----END CERTIFICATE-----\n"
        );
    }
}
