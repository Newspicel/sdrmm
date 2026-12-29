use sdrmm_wire::cps::{Codeplug, ConversionReport, GroupRadioState};

use crate::{
    convert::fit,
    group::{Person, personal},
    model,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Carried {
    pub device_id: i64,
    pub model_id: String,
    pub owner: Option<Person>,
}

/// The radios of a group and the codeplug they share.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Crew {
    pub shared: Option<Codeplug>,
    pub radios: Vec<Carried>,
}

impl Crew {
    fn people(&self) -> Vec<Person> {
        self.radios
            .iter()
            .filter_map(|radio| radio.owner.clone())
            .collect()
    }

    fn is_shared_id(&self, owner: &Person) -> bool {
        self.radios
            .iter()
            .filter_map(|radio| radio.owner.as_ref())
            .any(|other| other.dmr_id == owner.dmr_id && other.name != owner.name)
    }

    /// What one radio should hold, or the state that keeps it from getting anything.
    pub fn share(&self, radio: &Carried) -> Result<(Codeplug, ConversionReport), GroupRadioState> {
        let shared = self.shared.as_ref().ok_or(GroupRadioState::NoCodeplug)?;
        let owner = radio.owner.as_ref().ok_or(GroupRadioState::NoDmrId)?;
        if self.is_shared_id(owner) {
            return Err(GroupRadioState::SameDmrId);
        }
        let model = model(&radio.model_id).ok_or(GroupRadioState::NoCodeplug)?;
        Ok(fit(
            &personal(shared, owner, &self.people()),
            &radio.model_id,
            &model.limits(),
        ))
    }

    /// Where a radio stands, given the codeplug last written to it as JSON.
    pub fn state(
        &self,
        radio: &Carried,
        written: Option<&str>,
    ) -> Result<GroupRadioState, serde_json::Error> {
        let codeplug = match self.share(radio) {
            Ok((codeplug, _)) => codeplug,
            Err(state) => return Ok(state),
        };
        Ok(match written {
            None => GroupRadioState::New,
            Some(written) if written == serde_json::to_string(&codeplug)? => {
                GroupRadioState::Current
            }
            Some(_) => GroupRadioState::Behind,
        })
    }
}

#[must_use]
pub fn not_ready(state: GroupRadioState) -> &'static str {
    match state {
        GroupRadioState::NoCodeplug => "the group has no codeplug to share",
        GroupRadioState::NoDmrId => "the person with this radio has no DMR ID",
        GroupRadioState::SameDmrId => "two people in the group have the same DMR ID",
        GroupRadioState::New | GroupRadioState::Behind | GroupRadioState::Current => {
            "the radio is ready"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn carried(device_id: i64, name: &str, dmr_id: u32) -> Carried {
        Carried {
            device_id,
            model_id: crate::radtel::rt4d::MODEL_ID.to_owned(),
            owner: Some(Person {
                name: name.to_owned(),
                dmr_id,
            }),
        }
    }

    #[test]
    fn a_radio_is_new_then_current_then_behind() {
        let mut crew = Crew {
            shared: Some(Codeplug::empty()),
            radios: vec![carried(1, "Ann", 1), carried(2, "Ben", 2)],
        };
        let state = |crew: &Crew, written: Option<&str>| {
            crew.state(&crew.radios[0], written).expect("state")
        };
        assert_eq!(state(&crew, None), GroupRadioState::New);
        let (codeplug, _) = crew.share(&crew.radios[0]).expect("share");
        let written = serde_json::to_string(&codeplug).expect("json");
        assert_eq!(state(&crew, Some(&written)), GroupRadioState::Current);
        crew.radios.push(carried(3, "Cat", 3));
        assert_eq!(state(&crew, Some(&written)), GroupRadioState::Behind);
    }

    #[test]
    fn two_people_on_one_id_get_nothing() {
        let crew = Crew {
            shared: Some(Codeplug::empty()),
            radios: vec![carried(1, "Ann", 1), carried(2, "Ben", 1)],
        };
        assert_eq!(
            crew.share(&crew.radios[0]).err(),
            Some(GroupRadioState::SameDmrId)
        );
    }
}
