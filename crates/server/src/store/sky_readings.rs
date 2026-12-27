use rusqlite::params;
use sdrmm_wire::SkyReading;

use super::{Store, StoreError, now_rfc3339};

/// One reading a sky map keeps.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SkyRow {
    pub(crate) workspace: i64,
    pub(crate) node: String,
    pub(crate) reading: SkyReading,
}

impl Store {
    /// Keeps `rows`, but for those of a workspace deleted since they were taken: one such row
    /// would fail every row beside it.
    pub(crate) fn insert_sky_readings(&self, rows: &[SkyRow]) -> Result<(), StoreError> {
        if rows.is_empty() {
            return Ok(());
        }
        let now = now_rfc3339();
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO sky_readings (workspace_id, node, taken_at, reading) \
                 SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM workspaces WHERE id = ?1)",
            )?;
            for row in rows {
                insert.execute(params![
                    row.workspace,
                    row.node,
                    now,
                    serde_json::to_string(&row.reading)?,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The newest `limit` readings of a sky map, oldest first. A row this build cannot read
    /// is counted, not guessed at.
    pub(crate) fn sky_readings(
        &self,
        workspace: i64,
        node: &str,
        limit: usize,
    ) -> Result<(Vec<SkyReading>, usize), StoreError> {
        let conn = self.lock();
        let mut select = conn.prepare_cached(
            "SELECT reading FROM sky_readings WHERE workspace_id = ?1 AND node = ?2 \
             ORDER BY id DESC LIMIT ?3",
        )?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = select
            .query_map(params![workspace, node, limit], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<Result<Vec<String>, _>>()?;
        let stored = rows.len();
        let mut readings: Vec<SkyReading> = rows
            .iter()
            .filter_map(|json| serde_json::from_str(json).ok())
            .collect();
        readings.reverse();
        let unreadable = stored - readings.len();
        Ok((readings, unreadable))
    }

    pub(crate) fn clear_sky_readings(&self, workspace: i64, node: &str) -> Result<(), StoreError> {
        self.lock().execute(
            "DELETE FROM sky_readings WHERE workspace_id = ?1 AND node = ?2",
            params![workspace, node],
        )?;
        Ok(())
    }

    /// Drops all but the newest `keep` readings of a sky map.
    pub(crate) fn trim_sky_readings(
        &self,
        workspace: i64,
        node: &str,
        keep: usize,
    ) -> Result<usize, StoreError> {
        let keep = i64::try_from(keep).unwrap_or(i64::MAX);
        Ok(self.lock().execute(
            "DELETE FROM sky_readings WHERE workspace_id = ?1 AND node = ?2 AND id NOT IN ( \
                 SELECT id FROM sky_readings WHERE workspace_id = ?1 AND node = ?2 \
                 ORDER BY id DESC LIMIT ?3)",
            params![workspace, node, keep],
        )?)
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::{SkyPointing, SkyUnit, WorkspaceSnapshot};

    use super::*;

    fn reading(integral: f64) -> SkyReading {
        SkyReading {
            integration_s: 60.0,
            unit: SkyUnit::Kelvin,
            integral: Some(integral),
            pointing: Some(SkyPointing {
                azimuth_deg: 180.0,
                elevation_deg: 45.0,
                ra_deg: 10.0,
                dec_deg: 20.0,
                longitude_deg: 120.0,
                latitude_deg: -3.0,
            }),
            ..SkyReading::default()
        }
    }

    fn store() -> (Store, i64) {
        let store = Store::open(None).expect("a store");
        let workspace = store
            .create_workspace("sky", &WorkspaceSnapshot::empty())
            .expect("a workspace");
        (store, workspace)
    }

    fn row(workspace: i64, node: &str, integral: f64) -> SkyRow {
        SkyRow {
            workspace,
            node: node.to_owned(),
            reading: reading(integral),
        }
    }

    #[test]
    fn readings_come_back_oldest_first_and_per_map() {
        let (store, workspace) = store();
        let rows = [
            row(workspace, "map", 1.0),
            row(workspace, "other", 9.0),
            row(workspace, "map", 2.0),
            row(workspace, "map", 3.0),
        ];
        store.insert_sky_readings(&rows).expect("saved");
        let (kept, unreadable) = store.sky_readings(workspace, "map", 2).expect("read");
        assert_eq!(unreadable, 0);
        assert_eq!(kept, vec![reading(2.0), reading(3.0)]);
    }

    #[test]
    fn trimming_keeps_the_newest_and_clearing_takes_one_map() {
        let (store, workspace) = store();
        let rows: Vec<SkyRow> = (0..5)
            .map(|at| row(workspace, "map", f64::from(at)))
            .chain([row(workspace, "other", 9.0)])
            .collect();
        store.insert_sky_readings(&rows).expect("saved");
        assert_eq!(
            store
                .trim_sky_readings(workspace, "map", 2)
                .expect("trimmed"),
            3
        );
        let (kept, _) = store.sky_readings(workspace, "map", 10).expect("read");
        assert_eq!(kept, vec![reading(3.0), reading(4.0)]);
        store.clear_sky_readings(workspace, "map").expect("cleared");
        assert!(
            store
                .sky_readings(workspace, "map", 10)
                .expect("read")
                .0
                .is_empty()
        );
        assert_eq!(
            store
                .sky_readings(workspace, "other", 10)
                .expect("read")
                .0
                .len(),
            1
        );
    }

    #[test]
    fn a_row_this_build_cannot_read_is_counted() {
        let (store, workspace) = store();
        store
            .insert_sky_readings(&[row(workspace, "map", 1.0)])
            .expect("saved");
        store
            .lock()
            .execute(
                "INSERT INTO sky_readings (workspace_id, node, taken_at, reading) \
                 VALUES (?1, 'map', '', 'not json')",
                params![workspace],
            )
            .expect("a bad row");
        let (kept, unreadable) = store.sky_readings(workspace, "map", 10).expect("read");
        assert_eq!((kept.len(), unreadable), (1, 1));
    }

    #[test]
    fn a_reading_of_a_deleted_workspace_does_not_hold_up_the_others() {
        let (store, workspace) = store();
        let gone = workspace + 1;
        store
            .insert_sky_readings(&[row(gone, "map", 1.0), row(workspace, "map", 2.0)])
            .expect("saved");
        let (kept, _) = store.sky_readings(workspace, "map", 10).expect("read");
        assert_eq!(kept, vec![reading(2.0)]);
        let (lost, _) = store.sky_readings(gone, "map", 10).expect("read");
        assert_eq!(lost, Vec::new());
    }

    #[test]
    fn a_deleted_workspace_takes_its_readings() {
        let (store, workspace) = store();
        store
            .insert_sky_readings(&[row(workspace, "map", 1.0)])
            .expect("saved");
        store
            .lock()
            .execute("DELETE FROM workspaces WHERE id = ?1", params![workspace])
            .expect("deleted");
        let left: i64 = store
            .lock()
            .query_row("SELECT COUNT(*) FROM sky_readings", [], |row| row.get(0))
            .expect("a count");
        assert_eq!(left, 0);
    }
}
