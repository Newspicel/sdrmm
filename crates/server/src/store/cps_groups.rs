use rusqlite::{Connection, OptionalExtension, params};
use sdrmm_wire::cps::{CpsGroupRadioRequest, CpsGroupRequest};

use super::{
    Store, StoreError,
    cps::{check_dmr_id, check_name, refused},
    now_rfc3339,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GroupRow {
    pub id: i64,
    pub name: String,
    pub codeplug_id: Option<i64>,
    pub created_at: String,
    pub device_ids: Vec<i64>,
}

impl Store {
    pub(crate) fn create_cps_group(&self, request: &CpsGroupRequest) -> Result<i64, StoreError> {
        check_name(&request.name)?;
        let conn = self.lock();
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO cps_groups (name, codeplug_id, created_at) VALUES (?1, ?2, ?3)",
            params![request.name.trim(), request.codeplug_id, now_rfc3339()],
        )
        .map_err(|error| refused(error, || "codeplug"))?;
        let id = tx.last_insert_rowid();
        set_radios(&tx, id, &request.device_ids)?;
        tx.commit()?;
        Ok(id)
    }

    pub(crate) fn update_cps_group(
        &self,
        id: i64,
        request: &CpsGroupRequest,
    ) -> Result<(), StoreError> {
        check_name(&request.name)?;
        let conn = self.lock();
        let tx = conn.unchecked_transaction()?;
        let changed = tx
            .execute(
                "UPDATE cps_groups SET name = ?2, codeplug_id = ?3 WHERE id = ?1",
                params![id, request.name.trim(), request.codeplug_id],
            )
            .map_err(|error| refused(error, || "codeplug"))?;
        if changed == 0 {
            return Err(StoreError::CpsGroupNotFound(id));
        }
        set_radios(&tx, id, &request.device_ids)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn delete_cps_group(&self, id: i64) -> Result<(), StoreError> {
        let conn = self.lock();
        let changed = conn.execute("DELETE FROM cps_groups WHERE id = ?1", params![id])?;
        (changed > 0)
            .then_some(())
            .ok_or(StoreError::CpsGroupNotFound(id))
    }

    pub(crate) fn list_cps_groups(&self) -> Result<Vec<GroupRow>, StoreError> {
        let conn = self.lock();
        let mut groups = conn
            .prepare("SELECT id, name, codeplug_id, created_at FROM cps_groups ORDER BY name")?
            .query_map([], |row| {
                Ok(GroupRow {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    codeplug_id: row.get(2)?,
                    created_at: row.get(3)?,
                    device_ids: Vec::new(),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut radios = conn.prepare(
            "SELECT device_id FROM cps_group_radios JOIN cps_devices ON id = device_id \
             WHERE group_id = ?1 ORDER BY name",
        )?;
        for group in &mut groups {
            group.device_ids = radios
                .query_map(params![group.id], |row| row.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
        }
        Ok(groups)
    }

    pub(crate) fn cps_group(&self, id: i64) -> Result<GroupRow, StoreError> {
        self.list_cps_groups()?
            .into_iter()
            .find(|group| group.id == id)
            .ok_or(StoreError::CpsGroupNotFound(id))
    }

    pub(crate) fn add_cps_group_radio(
        &self,
        group_id: i64,
        request: &CpsGroupRadioRequest,
    ) -> Result<i64, StoreError> {
        check_name(&request.name)?;
        check_dmr_id(Some(request.dmr_id))?;
        let conn = self.lock();
        let tx = conn.unchecked_transaction()?;
        tx.query_row(
            "SELECT 1 FROM cps_groups WHERE id = ?1",
            params![group_id],
            |_| Ok(()),
        )
        .optional()?
        .ok_or(StoreError::CpsGroupNotFound(group_id))?;
        let owner = person(&tx, request.name.trim(), request.dmr_id)?;
        let device = match spare_radio(&tx, group_id, owner, &request.model_id)? {
            Some(device) => device,
            None => new_radio(&tx, owner, request.name.trim(), &request.model_id)?,
        };
        tx.execute(
            "INSERT INTO cps_group_radios (group_id, device_id) VALUES (?1, ?2)",
            params![group_id, device],
        )?;
        tx.commit()?;
        Ok(device)
    }

    pub(crate) fn cps_written(&self, device_id: i64) -> Result<Option<String>, StoreError> {
        let conn = self.lock();
        conn.query_row(
            "SELECT written FROM cps_devices WHERE id = ?1",
            params![device_id],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(StoreError::CpsDeviceNotFound(device_id))
    }

    pub(crate) fn set_cps_written(
        &self,
        device_id: i64,
        port: &str,
        codeplug: &str,
    ) -> Result<(), StoreError> {
        self.lock().execute(
            "UPDATE cps_devices SET port = ?2, written = ?3, written_at = ?4 WHERE id = ?1",
            params![device_id, port, codeplug, now_rfc3339()],
        )?;
        Ok(())
    }

    /// Once a write has begun, nobody knows what the radio holds until it ends well.
    pub(crate) fn forget_cps_written(&self, device_id: i64) -> Result<(), StoreError> {
        self.lock().execute(
            "UPDATE cps_devices SET written = NULL, written_at = NULL WHERE id = ?1",
            params![device_id],
        )?;
        Ok(())
    }
}

fn set_radios(conn: &Connection, group_id: i64, devices: &[i64]) -> Result<(), StoreError> {
    conn.execute(
        "DELETE FROM cps_group_radios WHERE group_id = ?1",
        params![group_id],
    )?;
    for device in devices {
        conn.execute(
            "INSERT OR IGNORE INTO cps_group_radios (group_id, device_id) VALUES (?1, ?2)",
            params![group_id, device],
        )
        .map_err(|error| refused(error, || "radio"))?;
    }
    Ok(())
}

fn person(conn: &Connection, name: &str, dmr_id: u32) -> Result<i64, StoreError> {
    let known = conn
        .query_row(
            "SELECT id FROM cps_users WHERE name = ?1",
            params![name],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = known {
        conn.execute(
            "UPDATE cps_users SET dmr_id = ?2 WHERE id = ?1",
            params![id, i64::from(dmr_id)],
        )?;
        return Ok(id);
    }
    conn.execute(
        "INSERT INTO cps_users (name, dmr_id, created_at) VALUES (?1, ?2, ?3)",
        params![name, i64::from(dmr_id), now_rfc3339()],
    )?;
    Ok(conn.last_insert_rowid())
}

/// A radio of that model the person has and the group does not.
fn spare_radio(
    conn: &Connection,
    group_id: i64,
    owner: i64,
    model_id: &str,
) -> Result<Option<i64>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT id FROM cps_devices WHERE owner_id = ?1 AND model_id = ?2 AND id NOT IN \
             (SELECT device_id FROM cps_group_radios WHERE group_id = ?3) ORDER BY id",
            params![owner, model_id, group_id],
            |row| row.get(0),
        )
        .optional()?)
}

fn new_radio(
    conn: &Connection,
    owner: i64,
    person: &str,
    model_id: &str,
) -> Result<i64, StoreError> {
    let mut name = person.to_owned();
    let mut count = 1;
    while conn
        .query_row(
            "SELECT 1 FROM cps_devices WHERE name = ?1",
            params![name],
            |_| Ok(()),
        )
        .optional()?
        .is_some()
    {
        count += 1;
        name = format!("{person} {count}");
    }
    conn.execute(
        "INSERT INTO cps_devices (name, model_id, owner_id, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![name, model_id, owner, now_rfc3339()],
    )?;
    Ok(conn.last_insert_rowid())
}
