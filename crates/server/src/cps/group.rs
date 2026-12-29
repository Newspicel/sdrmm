use std::collections::HashMap;

use sdrmm_cps::{
    crew::{Carried, Crew},
    operator::person,
};
use sdrmm_wire::cps::{
    Codeplug, ConversionReport, CpsDevice, CpsGroup, CpsGroupRadio, CpsUser, GroupRadioState,
};

use super::CpsJobError;
use crate::store::{GroupRow, Store, StoreError};

pub(super) struct Share {
    pub(super) device: CpsDevice,
    pub(super) codeplug_id: i64,
    pub(super) codeplug: Codeplug,
    pub(super) report: ConversionReport,
}

fn load(store: &Store, group: &GroupRow) -> Result<Crew, StoreError> {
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
            device_id: device.id,
            owner: device
                .owner_id
                .and_then(|id| users.get(&id))
                .and_then(person),
            model_id: device.model_id,
        })
        .collect();
    let shared = group
        .codeplug_id
        .map(|id| store.cps_codeplug(id))
        .transpose()?
        .map(|detail| detail.codeplug);
    Ok(Crew { shared, radios })
}

pub(crate) fn groups(store: &Store) -> Result<Vec<CpsGroup>, StoreError> {
    store
        .list_cps_groups()?
        .into_iter()
        .map(|group| {
            let crew = load(store, &group)?;
            let radios = crew
                .radios
                .iter()
                .map(|radio| {
                    let written = store.cps_written(radio.device_id)?;
                    Ok(CpsGroupRadio {
                        device_id: radio.device_id,
                        state: crew.state(radio, written.as_deref())?,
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

pub(super) fn share(store: &Store, group_id: i64, device_id: i64) -> Result<Share, CpsJobError> {
    let group = store.cps_group(group_id)?;
    let crew = load(store, &group)?;
    let radio = crew
        .radios
        .iter()
        .find(|radio| radio.device_id == device_id)
        .ok_or(StoreError::CpsDeviceNotFound(device_id))?;
    let (codeplug, report) = crew.share(radio).map_err(CpsJobError::NotReady)?;
    let codeplug_id = group
        .codeplug_id
        .ok_or(CpsJobError::NotReady(GroupRadioState::NoCodeplug))?;
    Ok(Share {
        device: store.cps_device(device_id)?,
        codeplug_id,
        codeplug,
        report,
    })
}
