use sdrmm_cps::{
    CpsError,
    convert::fit,
    crew::{Carried, Crew, not_ready},
    discovery::partition,
    merge::merge_for,
    model, models,
    operator::{apply_user, person},
    programmer::{self, Host, Order},
};
use sdrmm_serial::{SerialPortInfo, SerialPortType, UsbPortInfo};
use sdrmm_wire::cps::{
    Codeplug, ConversionReport, CpsConvertResponse, CpsPortsResponse, CpsUser, GroupRadioState,
    MergeMode, MergePart, RadioIdent, RadioModelsResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Deserialize)]
pub struct PagePort {
    pub port: String,
    pub vid: Option<u16>,
    pub pid: Option<u16>,
}

#[derive(Debug, Deserialize)]
pub struct CrewRadio {
    pub device_id: i64,
    pub model_id: String,
    pub owner: Option<CpsUser>,
    /// The codeplug last written to it, as [`Call::Write`] answered it.
    pub written: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CrewInput {
    pub shared: Option<Codeplug>,
    pub radios: Vec<CrewRadio>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Call {
    Models,
    Ports {
        ports: Vec<PagePort>,
    },
    /// Refuses what this build cannot hold and counts the rest.
    Check {
        model_id: String,
        codeplug: Box<Codeplug>,
    },
    Convert {
        codeplug: Box<Codeplug>,
        target_model_id: String,
        user: Option<CpsUser>,
    },
    Merge {
        model_id: String,
        codeplug: Box<Codeplug>,
        source_model_id: String,
        source: Box<Codeplug>,
        #[serde(default)]
        mode: MergeMode,
        #[serde(default)]
        parts: Vec<MergePart>,
    },
    /// Where each radio of a group stands.
    States {
        crew: CrewInput,
    },
    /// What one radio of a group should hold.
    Share {
        crew: CrewInput,
        device_id: i64,
    },
    Identify {
        model_id: String,
    },
    Read {
        model_id: String,
    },
    /// An image sent along is restored under the codeplug.
    Write {
        model_id: String,
        codeplug: Box<Codeplug>,
        user: Option<CpsUser>,
        fitted: Option<ConversionReport>,
    },
}

#[derive(Debug, Serialize)]
struct Shared {
    codeplug: Codeplug,
    report: ConversionReport,
}

#[derive(Debug, Serialize)]
struct ReadOff {
    codeplug: Codeplug,
}

#[derive(Debug, Serialize)]
struct Written {
    written: String,
}

#[derive(Debug)]
pub struct Answer {
    pub body: Value,
    pub image: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub text: String,
    pub cancelled: bool,
}

impl From<CpsError> for Failure {
    fn from(error: CpsError) -> Self {
        Self {
            text: error.to_string(),
            cancelled: error.is_cancelled(),
        }
    }
}

impl From<serde_json::Error> for Failure {
    fn from(error: serde_json::Error) -> Self {
        error.to_string().into()
    }
}

impl From<String> for Failure {
    fn from(text: String) -> Self {
        Self {
            text,
            cancelled: false,
        }
    }
}

impl From<&str> for Failure {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

fn plain(body: impl Serialize) -> Result<Answer, Failure> {
    Ok(Answer {
        body: serde_json::to_value(body)?,
        image: Vec::new(),
    })
}

fn radio(id: &str) -> Result<&'static dyn sdrmm_cps::RadioModel, Failure> {
    model(id).ok_or_else(|| CpsError::UnknownModel(id.to_owned()).into())
}

pub fn answer<H: Host<Error = CpsError>>(
    call: Call,
    image: Option<&[u8]>,
    host: &H,
) -> Result<Answer, Failure> {
    match call {
        Call::Models => plain(RadioModelsResponse {
            models: models().descriptors(),
        }),
        Call::Ports { ports } => plain(ports_of(ports)),
        Call::Check { model_id, codeplug } => {
            radio(&model_id)?;
            codeplug.check()?;
            plain(codeplug.counts())
        }
        Call::Convert {
            mut codeplug,
            target_model_id,
            user,
        } => {
            let target = radio(&target_model_id)?;
            if let Some(user) = user {
                apply_user(&mut codeplug, &user);
            }
            let (codeplug, report) = fit(&codeplug, &target_model_id, &target.limits());
            plain(CpsConvertResponse {
                report,
                codeplug,
                stored_id: None,
            })
        }
        Call::Merge {
            model_id,
            codeplug,
            source_model_id,
            source,
            mode,
            parts,
        } => {
            let target = (model_id.as_str(), &*codeplug);
            let (codeplug, report) =
                merge_for(target, (source_model_id.as_str(), &*source), mode, &parts)?;
            plain(CpsConvertResponse {
                report,
                codeplug,
                stored_id: None,
            })
        }
        Call::States { crew } => plain(states(crew)?),
        Call::Share { crew, device_id } => plain(share(crew, device_id)?),
        Call::Identify { model_id } => {
            let ident: RadioIdent = programmer::identify(radio(&model_id)?, host)?;
            plain(ident)
        }
        Call::Read { model_id } => {
            let (codeplug, image) = programmer::read(radio(&model_id)?, host)?;
            Ok(Answer {
                image: image.to_bytes(),
                ..plain(ReadOff { codeplug })?
            })
        }
        Call::Write {
            model_id,
            mut codeplug,
            user,
            fitted,
        } => {
            let radio = radio(&model_id)?;
            if let Some(user) = user {
                apply_user(&mut codeplug, &user);
            }
            let backup = image
                .map(|bytes| {
                    programmer::restorable(radio, bytes)
                        .ok_or("the codeplug holds no radio image this version can restore")
                })
                .transpose()?;
            let written = serde_json::to_string(&codeplug)?;
            let order = Order {
                codeplug: *codeplug,
                backup,
                fitted,
            };
            programmer::write(radio, host, order)?;
            plain(Written { written })
        }
    }
}

fn ports_of(ports: Vec<PagePort>) -> CpsPortsResponse {
    let infos = ports
        .into_iter()
        .map(|port| SerialPortInfo {
            port_name: port.port,
            port_type: match (port.vid, port.pid) {
                (Some(vid), Some(pid)) => SerialPortType::UsbPort(UsbPortInfo {
                    vid,
                    pid,
                    serial_number: None,
                    manufacturer: None,
                    product: None,
                }),
                _ => SerialPortType::Unknown,
            },
        })
        .collect();
    let (mut ports, ignored_ports) = partition(infos, models());
    for port in &mut ports {
        let names: Vec<String> = port
            .candidate_models
            .iter()
            .filter_map(|id| model(id))
            .map(|model| model.descriptor().model)
            .collect();
        if !names.is_empty() {
            port.label = format!("{} · {}", names.join(" / "), port.port);
        }
    }
    CpsPortsResponse {
        ports,
        ignored_ports,
    }
}

fn crew_of(input: CrewInput) -> (Crew, Vec<Option<String>>) {
    let (radios, written) = input
        .radios
        .into_iter()
        .map(|radio| {
            let carried = Carried {
                device_id: radio.device_id,
                model_id: radio.model_id,
                owner: radio.owner.as_ref().and_then(person),
            };
            (carried, radio.written)
        })
        .unzip();
    let crew = Crew {
        shared: input.shared,
        radios,
    };
    (crew, written)
}

fn states(input: CrewInput) -> Result<Vec<GroupRadioState>, Failure> {
    let (crew, written) = crew_of(input);
    crew.radios
        .iter()
        .zip(&written)
        .map(|(radio, written)| Ok(crew.state(radio, written.as_deref())?))
        .collect()
}

fn share(input: CrewInput, device_id: i64) -> Result<Shared, Failure> {
    let (crew, _) = crew_of(input);
    let radio = crew
        .radios
        .iter()
        .find(|radio| radio.device_id == device_id)
        .ok_or("the group has no such radio")?;
    let (codeplug, report) = crew.share(radio).map_err(not_ready)?;
    Ok(Shared { codeplug, report })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use sdrmm_cps::{SerialLink, TransferControl};
    use serde_json::json;

    use super::*;

    struct NoRadio;

    impl TransferControl for NoRadio {}

    impl Host for NoRadio {
        type Error = CpsError;

        fn open(&self, _baud: u32) -> Result<Box<dyn SerialLink>, CpsError> {
            Err(CpsError::Transport("no port".to_owned()))
        }

        fn pause(&self, _time: Duration) {}
    }

    fn ask(call: Value) -> Result<Value, String> {
        let call = serde_json::from_value(call).expect("a call");
        answer(call, None, &NoRadio)
            .map(|answer| answer.body)
            .map_err(|failure| failure.text)
    }

    fn codeplug() -> Value {
        json!({ "version": sdrmm_wire::cps::CODEPLUG_VERSION })
    }

    #[test]
    fn a_granted_port_is_named_after_the_radios_that_use_its_id() {
        let ports = ask(json!({ "op": "ports", "ports": [
            { "port": "1", "vid": 0x0483, "pid": 0x5740 },
            { "port": "2", "vid": 0x10c4, "pid": 0xea60 },
            { "port": "3" },
        ]}))
        .expect("ports");
        assert_eq!(ports["ports"][0]["label"], "AT-D890UV · 1");
        assert_eq!(ports["ports"][1]["label"], "Serial port · 2");
        assert_eq!(ports["ignored_ports"], json!(["3"]));
    }

    #[test]
    fn a_codeplug_of_another_version_or_radio_is_refused() {
        let check = |model: &str, version: u32| {
            ask(json!({ "op": "check", "model_id": model, "codeplug": { "version": version } }))
        };
        let version = sdrmm_wire::cps::CODEPLUG_VERSION;
        assert_eq!(
            check("radtel-rt4d", version).expect("counts")["channels"],
            0
        );
        assert!(check("radtel-rt4d", version + 1).is_err());
        assert!(check("nothing", version).is_err());
    }

    #[test]
    fn a_group_says_where_its_radios_stand_and_what_they_get() {
        let ann = json!({ "id": 1, "name": "Ann", "dmr_id": 7, "created_at": "" });
        let crew = |written: Value| {
            json!({ "shared": codeplug(), "radios": [
                { "device_id": 4, "model_id": "radtel-rt4d", "owner": ann, "written": written },
                { "device_id": 5, "model_id": "radtel-rt4d" },
            ]})
        };
        let states = |written| ask(json!({ "op": "states", "crew": crew(written) }));
        assert_eq!(states(Value::Null), Ok(json!(["new", "no_dmr_id"])));
        assert_eq!(states(json!("{}")), Ok(json!(["behind", "no_dmr_id"])));

        let share =
            |id: i64| ask(json!({ "op": "share", "crew": crew(Value::Null), "device_id": id }));
        assert_eq!(
            share(4).expect("share")["codeplug"]["radio_ids"][0]["number"],
            7
        );
        assert_eq!(
            share(5),
            Err("the person with this radio has no DMR ID".to_owned())
        );
    }

    #[test]
    fn a_port_that_does_not_open_fails_the_call() {
        let error =
            ask(json!({ "op": "identify", "model_id": "radtel-rt4d" })).expect_err("no port");
        assert_eq!(error, "serial transport: no port");
    }
}
