//! Media advisory (ACARS label SA), ported from libacars `media-adv.c`:
//! datalink availability reports: `0EV121314VS/optional text` = version
//! 0, link V Established at 12:13:14, links V and S available.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MediaAdvisory {
    pub established: bool,
    /// Link that changed state.
    pub current_link: char,
    /// Its name (see [`link_name`]), e.g. "VHF ACARS", "Default SATCOM".
    pub current_link_name: &'static str,
    /// HH:MM:SS UTC.
    pub time: String,
    /// Currently available links.
    pub available: Vec<char>,
    /// Their names, in the same order.
    pub available_names: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// `V` VHF ACARS, `S` default SATCOM, `H` HF, `G` Global Star, `C` ICO,
/// `2` VDL2, `X` Inmarsat Aero, `I` Iridium.
fn is_valid_link(c: char) -> bool {
    "VSHGC2XI".contains(c)
}

/// Name of a link code. Follows libacars except G, C and I, which use the
/// brand spelling and SATCOM like S ("Global Star Satcom", "ICO Satcom",
/// "Iridium Satcom" in libacars); acars-decoder-typescript `Label_SA` uses
/// the same names.
pub fn link_name(c: char) -> &'static str {
    match c {
        'V' => "VHF ACARS",
        'S' => "Default SATCOM",
        'H' => "HF",
        'G' => "Globalstar SATCOM",
        'C' => "ICO SATCOM",
        '2' => "VDL2",
        'X' => "Inmarsat Aero H/H+/I/L",
        'I' => "Iridium SATCOM",
        _ => "unknown",
    }
}

impl MediaAdvisory {
    /// "Default SATCOM lost at 09:03:53, VHF ACARS available".
    pub fn describe(&self) -> String {
        let avail = if self.available_names.is_empty() {
            "no link available".to_owned()
        } else {
            format!("{} available", self.available_names.join(", "))
        };
        format!(
            "{} {} at {}, {}",
            self.current_link_name,
            if self.established {
                "established"
            } else {
                "lost"
            },
            self.time,
            avail
        )
    }
}

pub fn parse(text: &str) -> Option<MediaAdvisory> {
    let b: Vec<char> = text.chars().collect();
    if b.len() < 9 || b[0] != '0' {
        return None;
    }
    let established = match b[1] {
        'E' => true,
        'L' => false,
        _ => return None,
    };
    let current_link = b[2];
    if !is_valid_link(current_link) {
        return None;
    }
    let digits: String = b[3..9].iter().collect();
    if !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (hh, mm, ss) = (&digits[0..2], &digits[2..4], &digits[4..6]);
    if hh.parse::<u8>().ok()? > 23 || mm.parse::<u8>().ok()? > 59 || ss.parse::<u8>().ok()? > 59 {
        return None;
    }

    let mut available = Vec::new();
    let mut i = 9;
    while i < b.len() && b[i] != '/' {
        if !is_valid_link(b[i]) {
            return None;
        }
        available.push(b[i]);
        i += 1;
    }
    let free_text = if i < b.len() && b[i] == '/' {
        let t: String = b[i + 1..].iter().collect();
        if t.is_empty() { None } else { Some(t) }
    } else {
        None
    };

    Some(MediaAdvisory {
        established,
        current_link,
        current_link_name: link_name(current_link),
        time: format!("{hh}:{mm}:{ss}"),
        available_names: available.iter().map(|&c| link_name(c)).collect(),
        available,
        text: free_text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_established_report() {
        let m = parse("0EV121314VS/EXTRA").unwrap();
        assert!(m.established);
        assert_eq!(m.current_link, 'V');
        assert_eq!(m.time, "12:13:14");
        assert_eq!(m.available, vec!['V', 'S']);
        assert_eq!(m.text.as_deref(), Some("EXTRA"));
    }

    #[test]
    fn parses_lost_report_no_text() {
        let m = parse("0L2235959V").unwrap();
        assert!(!m.established);
        assert_eq!(m.current_link, '2');
        assert_eq!(m.time, "23:59:59");
        assert_eq!(m.available, vec!['V']);
        assert_eq!(m.text, None);
    }

    #[test]
    fn matches_typescript_fixtures() {
        let m = parse("0EV222518V").unwrap();
        assert_eq!(
            m.describe(),
            "VHF ACARS established at 22:25:18, VHF ACARS available"
        );

        let m = parse("0EH0336242SH").unwrap();
        assert_eq!((m.current_link, m.time.as_str()), ('H', "03:36:24"));
        assert_eq!(m.available, vec!['2', 'S', 'H']);
        assert_eq!(m.available_names, vec!["VDL2", "Default SATCOM", "HF"]);

        let m = parse("0LS090353V/").unwrap();
        assert!(!m.established);
        assert_eq!(m.current_link_name, "Default SATCOM");
        assert_eq!(m.text, None);
        assert_eq!(
            m.describe(),
            "Default SATCOM lost at 09:03:53, VHF ACARS available"
        );

        let m = parse("0E21337432").unwrap();
        assert_eq!(m.current_link_name, "VDL2");
        assert_eq!(m.available, vec!['2']);

        let m = parse("0LV120000").unwrap();
        assert!(m.available.is_empty());
        assert_eq!(
            m.describe(),
            "VHF ACARS lost at 12:00:00, no link available"
        );

        let m = parse("0LH201544VS//302R15PMMMMMMM").unwrap();
        assert_eq!(m.available, vec!['V', 'S']);
        assert_eq!(m.text.as_deref(), Some("/302R15PMMMMMMM"));

        for bad in ["0EV1213V", "0EV121314VQ", "SOME FREE TEXT", "0LS302044V/"] {
            assert!(parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn serializes_link_names() {
        let v = serde_json::to_value(parse("0LS090353V/").unwrap()).unwrap();
        assert_eq!(v["current_link"], "S");
        assert_eq!(v["current_link_name"], "Default SATCOM");
        assert_eq!(v["available_names"], serde_json::json!(["VHF ACARS"]));
    }

    #[test]
    fn rejects_invalid() {
        assert!(parse("1EV121314V").is_none());
        assert!(parse("0EQ121314V").is_none());
        assert!(parse("0EV256060V").is_none());
        assert!(parse("short").is_none());
    }
}
