//! The application layer over one ACARS message: which decoder reads its text, tried in the
//! order xng (MIT, Kevin Elliott and the xng contributors) tries them, so a richer decode always
//! wins over a looser one.

use serde::Serialize;

use super::{
    adsc, agm_uplink, airline5z, arinc622, arinc702, cfb, fans_text, fpn, gate, loadsheet,
    maintenance, media_adv, met, miam, military, ohma, oooi, position, qseries, short_ops,
    sublabel, wxobs,
};
use crate::cpdlc::fans as cpdlc;

/// The longest text inside a MIAM transfer that is decoded, well past any report sent. A few
/// hundred octets inflate to megabytes, and the free-text matchers are not all linear.
const MOST_INNER: usize = 4 << 10;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "app", rename_all = "snake_case")]
pub enum AcarsApp {
    Adsc {
        #[serde(flatten)]
        envelope: arinc622::Envelope,
        #[serde(flatten)]
        message: adsc::AdscMessage,
    },
    Miam {
        #[serde(flatten)]
        frame: miam::MiamFrame,
        /// The ACARS message inside a single transfer, decoded like any other: when the CRC
        /// matches, or, for a PDU received cut short, its text up to the last `/`.
        #[serde(skip_serializing_if = "Option::is_none")]
        inner: Option<Box<AppDecode>>,
        /// The text inside is longer than any report and was not decoded.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        inner_too_long: bool,
    },
    Ohma {
        message: serde_json::Value,
    },
    Cpdlc {
        #[serde(flatten)]
        envelope: arinc622::Envelope,
        /// `message` (AT1), `connect_request` (CR1), `connect_confirm` (CC1) or
        /// `disconnect` (DR1).
        kind: &'static str,
        #[serde(flatten, skip_serializing_if = "Option::is_none")]
        message: Option<cpdlc::CpdlcMessage>,
        payload_hex: String,
    },
    MediaAdvisory(media_adv::MediaAdvisory),
    QSeries(qseries::QSeries),
    Cfb(cfb::Cfb),
    FlightPlan(fpn::FlightPlan),
    /// ARINC 702 FMS report on H1: RES responses, REQ element lists, progress and position
    /// reports, PWI winds and LDI takeoff data.
    Fms(Box<arinc702::FmsReport>),
    Airline5z(airline5z::Airline5z),
    /// Military (AMC-style) ARINC 702 report, on H1 and many other labels.
    Military(Box<military::MilitaryReport>),
    /// Weight and balance loadsheet, its acceptance by the crew, or a request for one.
    Loadsheet(Box<loadsheet::Loadsheet>),
    /// Gate assignment: arrival gate uplinks on label RA, pre-departure clearance departure
    /// gates (B3), and airline gate, stand and parking messages on other labels.
    Gate(gate::GateInfo),
    /// ARINC 622 character application: D-ATIS (TI2), AFN logon, departure (DC1) and oceanic
    /// (OC1) clearances, flight system messages (FS1).
    FansText(Box<fans_text::FansText>),
    /// D-ATIS or pre-departure clearance sent as free text behind a Type B AGM header (C1).
    AgmUplink(Box<agm_uplink::AgmUplink>),
    /// An ARINC 622 text uplink the network could not deliver, sent back on label HX.
    Undelivered(Box<agm_uplink::Undelivered>),
    /// Maintenance or engine monitoring report on H1.
    Maintenance(Box<maintenance::MaintenanceReport>),
    /// Weather observations (position, altitude, temperature, wind) on H1.
    WeatherObs(wxobs::WeatherReport),
    /// OOOI, door and operations reports on short labels, the label 52 ground clock and a few
    /// request and ground messages.
    ShortOps(short_ops::ShortOps),
}

impl AcarsApp {
    /// A MIAM frame with the ACARS message inside it decoded.
    pub fn miam(frame: miam::MiamFrame, downlink: bool) -> Self {
        let text = miam_inner_text(&frame);
        let inner_too_long = text.is_some_and(|(_, text)| text.len() > MOST_INNER);
        let inner = text
            .filter(|_| !inner_too_long)
            .map(|(pdu, text)| Box::new(miam_inner(pdu, text, downlink)));
        Self::Miam {
            frame,
            inner,
            inner_too_long,
        }
    }

    /// A position the application layer already carries, for labels whose free text holds none.
    /// A failed envelope CRC means the coordinates are guesses, so they stay off the map.
    fn position(&self) -> Option<position::Position> {
        match self {
            Self::Adsc { envelope, message } if envelope.crc_ok => message.reported_position(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AppDecode {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sublabel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mfi: Option<String>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub oooi: Option<oooi::Oooi>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<position::Position>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub met: Option<met::Met>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<AcarsApp>,
}

/// The structured application object inside an `app` value (see [`AppDecode::app_value`]):
/// nested under `app` when flat text fields sit beside it, else the value itself.
pub fn structured_app(app: &serde_json::Value) -> &serde_json::Value {
    match app.get("app") {
        Some(nested @ serde_json::Value::Object(_)) => nested,
        _ => app,
    }
}

impl AppDecode {
    pub fn is_empty(&self) -> bool {
        self.sublabel.is_none()
            && self.mfi.is_none()
            && self.oooi.is_none()
            && self.position.is_none()
            && self.met.is_none()
            && self.app.is_none()
    }

    /// The one `app` value a block carries: the flat text fields (OOOI, position, met) at the
    /// top, the structured decode nested under `app` when both are there. A position is kept
    /// only on downlinks (an uplink names other places, not where the aircraft is), and one the
    /// app already carries stays inside it.
    pub fn app_value(&self, downlink: bool) -> Option<serde_json::Value> {
        let mut flat = serde_json::Map::new();
        if let Some(serde_json::Value::Object(m)) = self
            .oooi
            .as_ref()
            .and_then(|o| serde_json::to_value(o).ok())
        {
            flat.extend(m);
        }
        let own = self.app.as_ref().and_then(AcarsApp::position);
        if downlink
            && self.position != own
            && let Some(at) = self
                .position
                .as_ref()
                .and_then(|p| serde_json::to_value(p).ok())
        {
            flat.insert("position".to_owned(), at);
        }
        if let Some(serde_json::Value::Object(m)) =
            self.met.as_ref().and_then(|m| serde_json::to_value(m).ok())
        {
            flat.extend(m);
        }
        let app = self.app.as_ref().and_then(|a| serde_json::to_value(a).ok());
        match (flat.is_empty(), app) {
            (true, app) => app,
            (false, None) => Some(serde_json::Value::Object(flat)),
            (false, Some(app)) => {
                flat.insert("app".to_owned(), app);
                Some(serde_json::Value::Object(flat))
            }
        }
    }
}

pub fn decode(label: &str, text: &str, downlink: bool) -> AppDecode {
    let mut out = AppDecode::default();
    let mut body = text;

    if label == "H1" {
        let (sublabel, mfi, rest) = sublabel::extract(text, downlink);
        out.sublabel = sublabel;
        out.mfi = mfi;
        body = rest;
    }

    out.app = match label {
        "A6" | "AA" | "B6" | "BA" => arinc622::parse(body, downlink),
        "A0" | "B0" | "A1" | "B1" | "A2" | "B2" | "A3" | "A4" | "B4" | "A9" | "B9" => {
            fans_text(body)
        }
        "H1" => decode_h1(text, body, out.sublabel.as_deref(), downlink),
        "MA" => miam::parse(body).map(|frame| AcarsApp::miam(frame, downlink)),
        "SA" => media_adv::parse(body).map(AcarsApp::MediaAdvisory),
        "5Z" => airline5z::parse(body).map(AcarsApp::Airline5z),
        "RA" => gate::parse(text)
            .map(AcarsApp::Gate)
            .or_else(|| military(text)),
        _ => qseries::decode(label, text)
            .map(AcarsApp::QSeries)
            .or_else(|| military(text))
            .or_else(|| loadsheet(text))
            .or_else(|| short_ops::parse(label, text).map(AcarsApp::ShortOps)),
    };
    out.app = out.app.or_else(|| fallback(label, text));

    out.oooi = oooi::decode(label, text).or_else(|| match &out.app {
        Some(AcarsApp::ShortOps(report)) => report.oooi(),
        _ => None,
    });
    out.position =
        position::decode(label, body).or_else(|| out.app.as_ref().and_then(AcarsApp::position));
    out.met = met::decode(label, text);
    out
}

/// H1 carries ARINC 622, character applications, military and FMS reports, a flight plan,
/// maintenance and weather reports, the `#CFB` family (told from the original text, whose
/// `#CFB` preamble is the sublabel already taken off `body`) or OHMA.
fn decode_h1(text: &str, body: &str, sublabel: Option<&str>, downlink: bool) -> Option<AcarsApp> {
    arinc622::parse(body, downlink)
        .or_else(|| fans_text(body))
        .or_else(|| military(body))
        .or_else(|| fpn::parse(body).map(AcarsApp::FlightPlan))
        .or_else(|| arinc702::parse(body).map(|r| AcarsApp::Fms(Box::new(r))))
        .or_else(|| h1_report(body, sublabel))
        .or_else(|| cfb_or_mdc(text, body))
        .or_else(|| ohma::parse(body).map(|message| AcarsApp::Ohma { message }))
        .or_else(|| mdc_continuation(body))
}

/// What is tried once no label-specific decoder read the text: AGM uplinks (C1), undelivered
/// uplinks (HX), loadsheets on any label, then gate reports last, so they never replace a
/// richer decode of the same text.
fn fallback(label: &str, text: &str) -> Option<AcarsApp> {
    match label {
        "C1" => agm_uplink::parse(text).map(|a| AcarsApp::AgmUplink(Box::new(a))),
        "HX" => agm_uplink::parse_undelivered(text).map(|u| AcarsApp::Undelivered(Box::new(u))),
        _ => None,
    }
    .or_else(|| loadsheet(text))
    .or_else(|| gate::parse_report(label, text).map(AcarsApp::Gate))
}

fn fans_text(body: &str) -> Option<AcarsApp> {
    fans_text::parse(body).map(|f| AcarsApp::FansText(Box::new(f)))
}

fn military(text: &str) -> Option<AcarsApp> {
    military::parse(text).map(|m| AcarsApp::Military(Box::new(m)))
}

fn loadsheet(text: &str) -> Option<AcarsApp> {
    loadsheet::may_be_loadsheet(text)
        .then(|| loadsheet::parse(text))
        .flatten()
        .map(|l| AcarsApp::Loadsheet(Box::new(l)))
}

fn maintenance(report: Option<maintenance::MaintenanceReport>) -> Option<AcarsApp> {
    report.map(|m| AcarsApp::Maintenance(Box::new(m)))
}

fn mdc_continuation(body: &str) -> Option<AcarsApp> {
    maintenance(maintenance::parse_mdc_continuation(body))
}

/// Airbus ACMS weather goes before the maintenance parsers, which would take its ACMS header.
/// A 787 `#EI` uplink is told apart only by its sublabel.
fn h1_report(body: &str, sublabel: Option<&str>) -> Option<AcarsApp> {
    wxobs::airbus_wx02(body)
        .and_then(|_| wxobs::parse(body))
        .map(AcarsApp::WeatherObs)
        .or_else(|| maintenance(maintenance::parse(body)))
        .or_else(|| {
            (sublabel == Some("EI"))
                .then(|| maintenance::parse_ei_command(body))
                .flatten()
                .map(|m| AcarsApp::Maintenance(Box::new(m)))
        })
        .or_else(|| wxobs::parse(body).map(AcarsApp::WeatherObs))
}

/// A headerless MDC block behind a bare `#CFB` sublabel is decoded, not labeled generic CFB.
fn cfb_or_mdc(text: &str, body: &str) -> Option<AcarsApp> {
    match cfb::classify(text) {
        Some(c) if c.kind != cfb::CfbKind::Generic => Some(AcarsApp::Cfb(c)),
        cfb => mdc_continuation(body).or_else(|| cfb.map(AcarsApp::Cfb)),
    }
}

/// What can be trusted of the ACARS message inside a MIAM single transfer: the whole text when
/// the CRC matches, the text up to its last `/` when the PDU arrived cut short (the field after
/// it may be cut), nothing otherwise.
fn miam_inner_text(frame: &miam::MiamFrame) -> Option<(&miam::CorePdu, &str)> {
    let miam::MiamFrame::SingleTransfer(p) = frame else {
        return None;
    };
    p.label.as_deref().filter(|l| *l != "MA")?;
    let text = p.text.as_deref()?;
    let text = if p.crc_ok == Some(true) {
        text
    } else if p.complete {
        return None;
    } else {
        text.get(..=text.rfind('/').filter(|&i| i > 0)?)?
    };
    Some((p, text))
}

fn miam_inner(pdu: &miam::CorePdu, text: &str, downlink: bool) -> AppDecode {
    let mut inner = decode(pdu.label.as_deref().unwrap_or_default(), text, downlink);
    if inner.sublabel.is_none() {
        inner.sublabel.clone_from(&pdu.sublabel);
    }
    inner
}

#[cfg(test)]
pub fn summary(app: &AcarsApp) -> Option<String> {
    match app {
        AcarsApp::Adsc { message, .. } => message.summary(),
        AcarsApp::Cpdlc {
            envelope, message, ..
        } => Some(match message {
            Some(m) if !m.text.is_empty() => format!(
                "CPDLC {} ({}) {}",
                envelope.imi.as_str(),
                envelope.gs_addr,
                m.text
            ),
            _ => format!("CPDLC {} ({})", envelope.imi.as_str(), envelope.gs_addr),
        }),
        AcarsApp::MediaAdvisory(m) => Some(format!("MEDIA-ADV {}", m.describe())),
        AcarsApp::QSeries(q) => Some(format!("{} {}", q.label, q.description)),
        AcarsApp::Cfb(c) => Some(if c.subtype.is_empty() {
            format!("CFB {}", c.description)
        } else {
            format!("CFB {} ({})", c.subtype, c.description)
        }),
        AcarsApp::FlightPlan(fp) => Some(format!(
            "FPN {}{}->{}",
            fp.flight_number
                .as_deref()
                .map_or_default(|f| format!("{f} ")),
            fp.origin.as_deref().unwrap_or("?"),
            fp.destination.as_deref().unwrap_or("?"),
        )),
        AcarsApp::Fms(r) => Some(r.summary()),
        AcarsApp::Airline5z(a) => Some(airline5z_summary(a)),
        AcarsApp::Military(m) => Some(m.summary()),
        AcarsApp::Loadsheet(l) => Some(l.summary()),
        AcarsApp::Gate(g) => Some(g.summary()),
        AcarsApp::FansText(f) => Some(f.summary()),
        AcarsApp::AgmUplink(a) => Some(a.summary()),
        AcarsApp::Undelivered(u) => Some(u.summary()),
        AcarsApp::Maintenance(m) => Some(m.summary()),
        AcarsApp::WeatherObs(w) => Some(w.summary()),
        AcarsApp::ShortOps(r) => Some(r.summary()),
        AcarsApp::Miam { frame, inner, .. } => Some(miam_summary(frame, inner.as_deref())),
        AcarsApp::Ohma { message } => Some(format!(
            "OHMA {}",
            message
                .pointer("/message/sysid")
                .or_else(|| message.get("version"))
                .map_or_default(|v| v.to_string().trim_matches('"').to_owned())
        )),
    }
}

#[cfg(test)]
fn airline5z_summary(a: &airline5z::Airline5z) -> String {
    match a {
        airline5z::Airline5z::Text { text } => format!("5Z TXT {text}"),
        airline5z::Airline5z::Typed {
            message_type,
            description,
            ..
        } => format!("5Z {message_type} ({description})"),
    }
}

#[cfg(test)]
fn miam_summary(frame: &miam::MiamFrame, inner: Option<&AppDecode>) -> String {
    match frame {
        miam::MiamFrame::SingleTransfer(p) => format!(
            "MIAM v{} {}{}{}{}{}",
            p.version,
            p.pdu_type,
            p.app_id.as_deref().map_or_default(|a| format!(" app={a}")),
            if p.compressed {
                format!(" ({} bytes inflated)", p.data_len)
            } else {
                String::new()
            },
            if p.complete { "" } else { " incomplete" },
            inner
                .and_then(|d| d.app.as_ref())
                .and_then(summary)
                .map_or_default(|s| format!(": {s}"))
        ),
        miam::MiamFrame::FileTransferReq { file_id, file_size } => {
            format!("MIAM file-transfer-req id={file_id} size={file_size}")
        }
        miam::MiamFrame::FileSegment {
            file_id,
            segment_id,
            ..
        } => format!("MIAM file-segment id={file_id} seg={segment_id}"),
        f => format!(
            "MIAM {}",
            serde_json::json!(f)["frame"].as_str().unwrap_or("frame")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transfer(text: String) -> serde_json::Value {
        let frame = miam::MiamFrame::SingleTransfer(miam::CorePdu {
            version: 1,
            pdu_type: "data",
            aircraft_id: None,
            app_id: None,
            msg_num: None,
            tail: None,
            label: Some("H1".to_owned()),
            sublabel: Some("DF".to_owned()),
            crc: None,
            crc_ok: Some(true),
            complete: true,
            compressed: true,
            data_len: text.len(),
            text: Some(text),
        });
        serde_json::to_value(AcarsApp::miam(frame, true)).unwrap()
    }

    #[test]
    fn a_miam_text_longer_than_any_report_is_marked_not_decoded() {
        let long = transfer(format!("1-2{}", "\n".repeat(4 << 20)));
        assert_eq!(long["inner_too_long"], true);
        assert!(long.get("inner").is_none());
        let fits = transfer(format!("1-2{}", "\n".repeat(1_000)));
        assert_eq!(fits["inner"]["sublabel"], "DF");
        assert!(fits.get("inner_too_long").is_none());
    }

    #[test]
    fn a_crafted_text_inside_a_miam_transfer_is_read_quickly() {
        let filled = |head: &str, repeated: &str| {
            let room = MOST_INNER - head.len();
            format!(
                "{head}{}",
                &repeated.repeat(room / repeated.len() + 1)[..room]
            )
        };
        for text in [
            filled("/PIKCLYA.CLA 1042 261201 EGGX ", "VIA A NAT A "),
            filled("APM", " "),
            filled("APM", "1 "),
            filled("B03A", "\n"),
            filled("B03A", "\r\nAPM "),
            filled(".SYDAXQF 080557\nAGM\nAN VH-ABC\n-", "CLEARED TO YANG VIA "),
        ] {
            let started = std::time::Instant::now();
            let read = transfer(text.clone());
            let took = started.elapsed();
            assert!(read.get("inner").is_some());
            assert!(took.as_secs() < 3, "{took:?} for {:?}", &text[..40]);
        }
    }
}
