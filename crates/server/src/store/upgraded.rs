use rusqlite::{Connection, OptionalExtension, params};
use sdrmm_wire::{WorkspaceSnapshot, WorkspaceState};
use serde_json::Value;

use super::{StoreError, current_snapshot, now_rfc3339, secrets, steps, typed_snapshot};

/// A stored text beside the mark of the steps that last found it current.
#[derive(Clone, Copy)]
pub(super) struct Marked<'a> {
    pub(super) json: &'a str,
    pub(super) mark: Option<&'a str>,
}

/// Whether `mark` is the mark of now, so the text it sits beside reads as stored.
pub(super) fn is_current(mark: Option<&str>) -> Result<bool, StoreError> {
    Ok(mark == Some(steps::mark()?.as_str()))
}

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
        if is_current(self.mark.as_deref())? {
            return Ok(current_snapshot(&self.json)?);
        }
        let (snapshot, mark) = steps::upgrade_marked(&serde_json::from_str(&self.json)?)?;
        if let Some(mark) = &mark {
            steps::stamp(conn, id, mark)?;
        }
        Ok(typed_snapshot(&snapshot)?)
    }

    pub(super) fn marked(&self) -> Marked<'_> {
        Marked {
            json: &self.json,
            mark: self.mark.as_deref(),
        }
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

    pub(super) fn marked(&self) -> Marked<'_> {
        Marked {
            json: &self.json,
            mark: self.mark.as_ref().map(steps::Mark::as_str),
        }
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

type Steps = fn(&Value) -> Result<(Value, Option<steps::Mark>), StoreError>;

/// A stored text after its steps: what a read gives, whether that is a new text to store, and
/// the mark to stamp when it is not.
pub(super) struct Passed {
    pub(super) json: String,
    pub(super) rewritten: bool,
    pub(super) mark: Option<steps::Mark>,
}

impl Passed {
    pub(super) fn of_snapshot(json: String) -> Result<Self, StoreError> {
        Self::of(json, steps::upgrade_marked)
    }

    pub(super) fn of_state(json: String) -> Result<Self, StoreError> {
        Self::of(json, steps::upgrade_state_marked)
    }

    fn of(json: String, steps: Steps) -> Result<Self, StoreError> {
        let stored = serde_json::from_str(&json)?;
        let (upgraded, mark) = steps(&stored)?;
        if mark.is_some() || upgraded == stored {
            return Ok(Self {
                json,
                rewritten: false,
                mark,
            });
        }
        Ok(Self {
            json: serde_json::to_string(&upgraded)?,
            rewritten: true,
            mark: None,
        })
    }
}

/// Workspace `id`'s settings as a read gives them. A row marked current is taken as stored; any
/// other runs the state steps, is rewritten when they change it and marked when they do not.
pub(super) fn read_workspace_state(
    conn: &Connection,
    id: i64,
) -> Result<WorkspaceState, StoreError> {
    let stored: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT state, upgraded FROM workspace_state WHERE workspace_id = ?1",
            params![id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((json, mark)) = stored else {
        return Ok(WorkspaceState::new());
    };
    let json = if is_current(mark.as_deref())? {
        json
    } else {
        let passed = Passed::of_state(json)?;
        if passed.rewritten {
            conn.execute(
                "UPDATE workspace_state SET state = ?2 WHERE workspace_id = ?1",
                params![id, passed.json],
            )?;
        } else if let Some(mark) = &passed.mark {
            stamp_state(conn, id, mark)?;
        }
        passed.json
    };
    Ok(serde_json::from_str::<WorkspaceState>(&json)?.current())
}

/// Stores `state` as workspace `id`'s settings the way the state steps leave it, marked when
/// they leave it as it is.
pub(super) fn write_workspace_state(
    conn: &Connection,
    id: i64,
    state: &WorkspaceState,
) -> Result<(), StoreError> {
    let passed = Passed::of_state(serde_json::to_string(state)?)?;
    conn.execute(
        "INSERT INTO workspace_state (workspace_id, updated_at, state) VALUES (?1, ?2, ?3) \
         ON CONFLICT(workspace_id) DO UPDATE SET updated_at = ?2, state = ?3",
        params![id, now_rfc3339(), passed.json],
    )?;
    if let Some(mark) = &passed.mark {
        stamp_state(conn, id, mark)?;
    }
    Ok(())
}

/// Marks workspace `id`'s settings current for `mark`. Any later change to their text clears
/// the mark: the `workspace_state_unmark` trigger sees to that for every writer.
fn stamp_state(conn: &Connection, id: i64, mark: &steps::Mark) -> Result<(), StoreError> {
    conn.execute(
        "UPDATE workspace_state SET upgraded = ?2 WHERE workspace_id = ?1",
        params![id, mark.as_str()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests;
