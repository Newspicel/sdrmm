use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use utoipa::ToSchema;

/// A decoder's settings as the wire carries them: its type id and its own settings object.
///
/// Only the decoder that owns `type_id` knows the shape of `settings`; everything else passes it
/// through untouched.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ChannelParams {
    #[serde(rename = "type")]
    pub type_id: String,
    #[serde(default = "empty_object")]
    #[schema(value_type = std::collections::BTreeMap<String, Value>)]
    pub settings: Value,
    /// The settings as asked, held while the decoder shapes some of them into `settings`, so a
    /// later change shapes from what was asked. Absent while the two agree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<std::collections::BTreeMap<String, Value>>)]
    pub asked: Option<Value>,
}

/// A decoder's typed settings struct, named by the type id it is registered under.
pub trait DecoderSettings: Serialize + DeserializeOwned + Default + Clone {
    const TYPE_ID: &'static str;
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

impl ChannelParams {
    /// Settings left to the decoder's defaults.
    #[must_use]
    pub fn bare(type_id: impl Into<String>) -> Self {
        Self::holding(type_id, empty_object())
    }

    pub fn new(type_id: impl Into<String>, settings: &impl Serialize) -> Result<Self, String> {
        serde_json::to_value(settings)
            .map(|settings| Self::holding(type_id, settings))
            .map_err(|error| error.to_string())
    }

    /// `settings` as a decoder's settings object, with nothing asked beyond them.
    #[must_use]
    pub fn holding(type_id: impl Into<String>, settings: Value) -> Self {
        Self {
            type_id: type_id.into(),
            settings,
            asked: None,
        }
    }

    /// The settings as asked: `asked` where the decoder shaped them, `settings` otherwise.
    #[must_use]
    pub fn wanted(&self) -> &Value {
        self.asked.as_ref().unwrap_or(&self.settings)
    }

    /// These params as asked, before any decoder shaped them.
    #[must_use]
    pub fn asking(&self) -> Self {
        Self::holding(&self.type_id, self.wanted().clone())
    }

    /// These params with what they ask stated outright, so a host takes them whole and not as
    /// an edit of the ones it holds.
    #[must_use]
    pub fn stated(&self) -> Self {
        Self {
            asked: Some(self.wanted().clone()),
            ..self.clone()
        }
    }

    pub fn of<P: DecoderSettings>(settings: &P) -> Result<Self, String> {
        Self::new(P::TYPE_ID, settings)
    }

    #[must_use]
    pub fn type_id(&self) -> &str {
        &self.type_id
    }

    #[must_use]
    pub fn is<P: DecoderSettings>(&self) -> bool {
        self.type_id == P::TYPE_ID
    }

    /// The settings as the decoder's own struct, absent fields taking its defaults.
    pub fn parse<P: DeserializeOwned>(&self) -> Result<P, String> {
        let parsed = match &self.settings {
            Value::Null => P::deserialize(&empty_object()),
            settings => P::deserialize(settings),
        };
        parsed.map_err(|error| format!("{} settings: {error}", self.type_id))
    }

    /// Every setting checked against `form`, the form its decoder publishes.
    pub fn check_form(&self, form: &[super::SettingField]) -> Result<(), String> {
        super::form::check(&self.type_id, &self.settings, form)
    }

    /// The settings as `P`, refusing settings that belong to another decoder.
    pub fn decode<P: DecoderSettings>(&self) -> Result<P, String> {
        if self.is::<P>() {
            self.parse()
        } else {
            Err(format!(
                "{} channel got {} settings",
                P::TYPE_ID,
                self.type_id
            ))
        }
    }

    /// The settings as `P`, only when they belong to `P`'s decoder.
    #[must_use]
    pub fn typed<P: DecoderSettings>(&self) -> Option<P> {
        if self.is::<P>() {
            self.parse().ok()
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct Probe {
        #[serde(default)]
        width_hz: f64,
    }

    impl DecoderSettings for Probe {
        const TYPE_ID: &'static str = "probe";
    }

    #[test]
    fn params_keep_the_tagged_wire_shape() {
        let params = ChannelParams::of(&Probe { width_hz: 5.0 }).expect("probe serializes");
        let json = serde_json::to_value(&params).expect("params serialize");
        assert_eq!(
            json,
            serde_json::json!({"type": "probe", "settings": {"width_hz": 5.0}})
        );
        let back: ChannelParams = serde_json::from_value(json).expect("params parse");
        assert_eq!(back.typed::<Probe>(), Some(Probe { width_hz: 5.0 }));
    }

    #[test]
    fn asked_settings_ride_the_wire_only_while_they_differ() {
        let plain = ChannelParams::of(&Probe { width_hz: 5.0 }).expect("probe serializes");
        assert_eq!(plain.wanted(), &plain.settings);
        let json = serde_json::to_value(&plain).expect("params serialize");
        assert!(json.get("asked").is_none(), "{json}");

        let shaped = ChannelParams {
            asked: Some(serde_json::json!({"width_hz": 1.0})),
            ..plain
        };
        assert_eq!(shaped.wanted(), &serde_json::json!({"width_hz": 1.0}));
        let json = serde_json::to_value(&shaped).expect("params serialize");
        assert_eq!(json["asked"], serde_json::json!({"width_hz": 1.0}));
        let back: ChannelParams = serde_json::from_value(json).expect("params parse");
        assert_eq!(back, shaped);
        assert_eq!(
            shaped.asking(),
            ChannelParams::of(&Probe { width_hz: 1.0 }).expect("probe")
        );
        assert_eq!(shaped.stated(), shaped);
        assert_eq!(back.asking().stated().asked, shaped.asked);
    }

    #[test]
    fn missing_settings_take_the_decoder_defaults() {
        let params: ChannelParams =
            serde_json::from_value(serde_json::json!({"type": "probe"})).expect("bare params");
        assert_eq!(params.parse::<Probe>(), Ok(Probe::default()));
        assert_eq!(ChannelParams::bare("other").typed::<Probe>(), None);
    }
}
