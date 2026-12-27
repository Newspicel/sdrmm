use sdrmm_engine::EngineError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Engine(#[from] EngineError),
    #[error("audio: {0}")]
    Audio(#[from] sdrmm_audio_out::Error),
    #[error("no demodulator with audio is installed")]
    NoModes,
    #[error("{0} is not a demodulator")]
    UnknownMode(String),
    #[error("{}", match .0 { Some(id) => format!("no radio {id}"), None => "no radio found".to_owned() })]
    NoRadio(Option<String>),
    #[error("a number is needed")]
    NotANumber,
    #[error("speaker thread: {0}")]
    Thread(#[from] std::io::Error),
}
