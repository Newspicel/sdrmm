use rusqlite::{Connection, OptionalExtension, params};
use sdrmm_wire::WorkspaceSnapshot;

use super::{StoreError, current_version, secrets, steps, typed_snapshot};

/// A workspace row as stored, with the mark of the steps that last found it current.
pub(super) struct StoredRow {
    pub(super) revision: u64,
    pub(super) json: String,
    mark: Option<String>,
}

pub(super) fn read_row(conn: &Connection, id: i64) -> Result<StoredRow, StoreError> {
    conn.query_row(
        "SELECT revision, snapshot, upgraded FROM workspaces WHERE id = ?1",
        params![id],
        |row| {
            Ok(StoredRow {
                revision: row.get::<_, i64>(0)?.unsigned_abs(),
                json: row.get(1)?,
                mark: row.get(2)?,
            })
        },
    )
    .optional()?
    .ok_or(StoreError::WorkspaceNotFound(id))
}

impl StoredRow {
    /// The snapshot a read gives. A row marked current is taken as stored; any other runs the
    /// steps, and is marked current when they change nothing.
    pub(super) fn snapshot(
        &self,
        conn: &Connection,
        id: i64,
    ) -> Result<WorkspaceSnapshot, StoreError> {
        if self.mark.as_deref() == Some(steps::mark()?.as_str()) {
            return Ok(current_version(serde_json::from_str(&self.json)?)?);
        }
        let (snapshot, mark) = steps::upgrade_marked(&serde_json::from_str(&self.json)?)?;
        if let Some(mark) = &mark {
            steps::stamp(conn, id, mark)?;
        }
        Ok(typed_snapshot(&snapshot)?)
    }
}

/// A snapshot ready to store: its text, what a read of that text gives, and the mark to stamp
/// when the steps leave the text as it is.
pub(super) struct Upgraded {
    pub(super) json: String,
    pub(super) snapshot: WorkspaceSnapshot,
    mark: Option<steps::Mark>,
}

impl Upgraded {
    pub(super) fn of(snapshot: &WorkspaceSnapshot) -> Result<Self, StoreError> {
        let json = serde_json::to_string(snapshot)?;
        let (upgraded, mark) = steps::upgrade_marked(&serde_json::from_str(&json)?)?;
        Ok(Self {
            json,
            snapshot: typed_snapshot(&upgraded)?,
            mark,
        })
    }

    /// Stores this as workspace `id` at `revision`.
    pub(super) fn write(
        &self,
        conn: &Connection,
        id: i64,
        revision: u64,
    ) -> Result<(), StoreError> {
        conn.execute(
            "UPDATE workspaces SET snapshot = ?2, nodes = ?3, revision = ?4, updated_at = ?5 \
             WHERE id = ?1",
            params![
                id,
                self.json,
                self.snapshot.graph.nodes.len() as i64,
                i64::try_from(revision).unwrap_or(i64::MAX),
                super::now_rfc3339()
            ],
        )?;
        if let Some(mark) = &self.mark {
            steps::stamp(conn, id, mark)?;
        }
        secrets::collect(conn)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
