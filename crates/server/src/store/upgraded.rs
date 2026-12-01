use rusqlite::{Connection, OptionalExtension, params};
use sdrmm_wire::{WorkspaceNoticeKind, WorkspaceSnapshot, WorkspaceState};
use serde_json::Value;

use super::{
    StoreError, coherent_break::insert_notices, current_snapshot, now_rfc3339, secrets, steps,
    typed_snapshot,
};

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
        let stepped = steps::upgrade_marked(&serde_json::from_str(&self.json)?)?;
        if let Some(mark) = &stepped.mark {
            steps::stamp(conn, id, mark)?;
        }
        Ok(typed_snapshot(&stepped.value)?)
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
        let stepped = steps::upgrade_marked(&serde_json::from_str(&json)?)?;
        Ok(Self {
            json,
            snapshot: typed_snapshot(&stepped.value)?,
            mark: stepped.mark,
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

type Steps = fn(&Value) -> Result<steps::Stepped, StoreError>;

/// A stored text after its steps: what a read gives, whether that is a new text to store, the
/// mark to stamp when it is not, and what the steps changed when it is.
pub(super) struct Passed {
    pub(super) json: String,
    pub(super) rewritten: bool,
    pub(super) mark: Option<steps::Mark>,
    notices: Vec<WorkspaceNoticeKind>,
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
        let stepped = steps(&stored)?;
        if stepped.mark.is_some() || stepped.value == stored {
            return Ok(Self {
                json,
                rewritten: false,
                mark: stepped.mark,
                notices: Vec::new(),
            });
        }
        Ok(Self {
            json: serde_json::to_string(&stepped.value)?,
            rewritten: true,
            mark: None,
            notices: stepped.notices,
        })
    }
}

/// Runs `work` whole or not at all: in the transaction `conn` is in, or one of its own.
fn atomically(
    conn: &Connection,
    work: impl FnOnce() -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    if !conn.is_autocommit() {
        return work();
    }
    let tx = conn.unchecked_transaction()?;
    work()?;
    Ok(tx.commit()?)
}

/// Workspace `id`'s settings as a read gives them. A row marked current is taken as stored; any
/// other runs the state steps, is rewritten when they change it and marked when they do not.
/// What a rewrite changed is kept as the workspace's notices, so the operator hears of it once.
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
            atomically(conn, || {
                conn.execute(
                    "UPDATE workspace_state SET state = ?2 WHERE workspace_id = ?1",
                    params![id, passed.json],
                )?;
                insert_notices(conn, id, &passed.notices)
            })?;
        } else if let Some(mark) = &passed.mark {
            stamp_state(conn, id, mark)?;
        }
        passed.json
    };
    Ok(serde_json::from_str::<WorkspaceState>(&json)?.current())
}

/// Stores `state` as workspace `id`'s settings the way the state steps leave it, marked when
/// they leave it as it is and with a notice of what they changed when they do not.
pub(super) fn write_workspace_state(
    conn: &Connection,
    id: i64,
    state: &WorkspaceState,
) -> Result<(), StoreError> {
    store_workspace_state(conn, id, state).map(drop)
}

/// Stores `state` as [`write_workspace_state`] does and answers it as stored, for a caller
/// that hands the state on: what it hands on is then what a read gives.
pub(super) fn settle_workspace_state(
    conn: &Connection,
    id: i64,
    state: &WorkspaceState,
) -> Result<WorkspaceState, StoreError> {
    let stored = store_workspace_state(conn, id, state)?;
    Ok(serde_json::from_str::<WorkspaceState>(&stored)?.current())
}

fn store_workspace_state(
    conn: &Connection,
    id: i64,
    state: &WorkspaceState,
) -> Result<String, StoreError> {
    let passed = Passed::of_state(serde_json::to_string(state)?)?;
    atomically(conn, || {
        conn.execute(
            "INSERT INTO workspace_state (workspace_id, updated_at, state) VALUES (?1, ?2, ?3) \
             ON CONFLICT(workspace_id) DO UPDATE SET updated_at = ?2, state = ?3",
            params![id, now_rfc3339(), passed.json],
        )?;
        insert_notices(conn, id, &passed.notices)
    })?;
    if let Some(mark) = &passed.mark {
        stamp_state(conn, id, mark)?;
    }
    Ok(passed.json)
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
