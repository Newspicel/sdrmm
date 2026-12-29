use std::collections::HashMap;

use sdrmm_cps::{
    convert::fit,
    group::{Person, personal},
    model,
};
use sdrmm_wire::cps::{
    Codeplug, ConversionReport, CpsDevice, CpsGroup, CpsGroupRadio, CpsUser, GroupRadioState,
};

use super::{CpsJobError, air_name};
use crate::store::{GroupRow, Store, StoreError};

pub(super) struct Share {
    pub(super) device: CpsDevice,
    pub(super) codeplug_id: i64,
    pub(super) codeplug: Codeplug,
    pub(super) report: ConversionReport,
}

struct Carried {
    device: CpsDevice,
    owner: Option<Person>,
}

struct Crew {
    shared: Option<(i64, Codeplug)>,
    radios: Vec<Carried>,
}

impl Crew {
    fn load(store: &Store, group: &GroupRow) -> Result<Self, StoreError> {
        let users: HashMap<i64, CpsUser> = store
            .list_cps_users()?
            .into_iter()
            .map(|user| (user.id, user))
            .collect();
        let radios = store
            .list_cps_devices()?
            .into_iter()
            .filter(|device| group.device_ids.contains(&device.id))
            .map(|device| Carried {
                owner: device
                    .owner_id
                    .and_then(|id| users.get(&id))
                    .and_then(person),
                device,
            })
            .collect();
        let shared = group
            .codeplug_id
            .map(|id| Ok::<_, StoreError>((id, store.cps_codeplug(id)?.codeplug)))
            .transpose()?;
        Ok(Self { shared, radios })
    }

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
    fn share(&self, radio: &Carried) -> Result<(i64, Codeplug, ConversionReport), GroupRadioState> {
        let (id, shared) = self.shared.as_ref().ok_or(GroupRadioState::NoCodeplug)?;
        let owner = radio.owner.as_ref().ok_or(GroupRadioState::NoDmrId)?;
        if self.is_shared_id(owner) {
            return Err(GroupRadioState::SameDmrId);
        }
        let model = model(&radio.device.model_id).ok_or(GroupRadioState::NoCodeplug)?;
        let (codeplug, report) = fit(
            &personal(shared, owner, &self.people()),
            &radio.device.model_id,
            &model.limits(),
        );
        Ok((*id, codeplug, report))
    }
}

fn person(user: &CpsUser) -> Option<Person> {
    Some(Person {
        name: air_name(user),
        dmr_id: user.dmr_id?,
    })
}

pub(crate) fn groups(store: &Store) -> Result<Vec<CpsGroup>, StoreError> {
    store
        .list_cps_groups()?
        .into_iter()
        .map(|group| {
            let crew = Crew::load(store, &group)?;
            let radios = crew
                .radios
                .iter()
                .map(|radio| {
                    Ok(CpsGroupRadio {
                        device_id: radio.device.id,
                        state: state(store, &crew, radio)?,
                    })
                })
                .collect::<Result<Vec<_>, StoreError>>()?;
            Ok(CpsGroup {
                id: group.id,
                name: group.name,
                codeplug_id: group.codeplug_id,
                radios,
                created_at: group.created_at,
            })
        })
        .collect()
}

fn state(store: &Store, crew: &Crew, radio: &Carried) -> Result<GroupRadioState, StoreError> {
    let codeplug = match crew.share(radio) {
        Ok((_, codeplug, _)) => codeplug,
        Err(state) => return Ok(state),
    };
    Ok(match store.cps_written(radio.device.id)? {
        None => GroupRadioState::New,
        Some(written) if written == serde_json::to_string(&codeplug)? => GroupRadioState::Current,
        Some(_) => GroupRadioState::Behind,
    })
}

pub(super) fn share(store: &Store, group_id: i64, device_id: i64) -> Result<Share, CpsJobError> {
    let crew = Crew::load(store, &store.cps_group(group_id)?)?;
    let radio = crew
        .radios
        .iter()
        .find(|radio| radio.device.id == device_id)
        .ok_or(StoreError::CpsDeviceNotFound(device_id))?;
    let (codeplug_id, codeplug, report) = crew.share(radio).map_err(CpsJobError::NotReady)?;
    Ok(Share {
        device: radio.device.clone(),
        codeplug_id,
        codeplug,
        report,
    })
}
