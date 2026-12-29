use std::{
    borrow::{Borrow, Cow},
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Mutex, MutexGuard},
};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params, params_from_iter, types::Value};
use sdrmm_wire::{
    Bookmark, CreateBookmarkRequest, DecoderLogEntry, DecoderLogQuery, DeviceBackend,
    DeviceSettings, EventKind, LogScope, NodeKind, PatchError, PatchGraph, PresetInfo,
    PresetSnapshot, RecordingInfo, SaveRadioRequest, SavedRadio, UpdateWorkspaceRequest,
    WORKSPACE_SNAPSHOT_VERSION, WorkspaceDetail, WorkspaceError, WorkspaceExport, WorkspaceInfo,
    WorkspaceNoticeKind, WorkspaceSnapshot, WorkspaceState, WorkspacesResponse,
};

use history::{RecordedSettings, Step};
use upgraded::{
    StoredRow, Upgraded, read_row, read_workspace_state, settle_workspace_state,
    write_workspace_state,
};

use crate::events::Routed;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("preset {0} not found")]
    PresetNotFound(i64),
    #[error("bookmark {0} not found")]
    BookmarkNotFound(i64),
    #[error("saved radio {0} not found")]
    SavedRadioNotFound(i64),
    #[error("recording {0} not found")]
    RecordingNotFound(i64),
    #[error("workspace {0} not found")]
    WorkspaceNotFound(i64),
    #[error("notice {0} not found")]
    NoticeNotFound(i64),
    #[error("phone {0} not found")]
    PhoneNotFound(String),
    #[error("the pairing code is gone")]
    OfferGone,
    #[error("radio operator {0} not found")]
    CpsUserNotFound(i64),
    #[error("radio {0} not found")]
    CpsDeviceNotFound(i64),
    #[error("codeplug {0} not found")]
    CpsCodeplugNotFound(i64),
    #[error("radio group {0} not found")]
    CpsGroupNotFound(i64),
    #[error("that {0} is not usable")]
    CpsField(&'static str),
    #[error("that name is already taken")]
    CpsNameTaken,
    #[error("account {0} not found")]
    AccountNotFound(String),
    #[error("unusable account {0}")]
    AccountField(&'static str),
    #[error("antenna {0} not found")]
    NanoVnaAntennaNotFound(i64),
    #[error("measurement {0} not found")]
    NanoVnaMeasurementNotFound(i64),
    #[error("unusable {0}")]
    NanoVnaField(&'static str),
    #[error("an antenna with that name exists")]
    NanoVnaNameTaken,
    #[error("a workspace named {0:?} already exists")]
    WorkspaceNameTaken(String),
    #[error("workspace {id} moved on (revision {current}, not {sent}), reload and reapply")]
    WorkspaceConflict { id: i64, sent: u64, current: u64 },
    #[error("workspace {id} has nothing to {step}")]
    WorkspaceHistoryEnd { id: i64, step: &'static str },
    #[error("invalid workspace layout: {0}")]
    WorkspaceLayout(#[from] sdrmm_wire::WorkspaceError),
    #[error("not an RFC3339 timestamp: {0}")]
    Timestamp(String),
    #[error("not a device_set:channel list: {0}")]
    Sources(String),
    #[error("database: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("stored snapshot corrupt: {0}")]
    Corrupt(#[from] serde_json::Error),
    #[error(
        "this database is newer than SDRmm (schema {found}, supported {known}); update SDRmm or \
         move the database away"
    )]
    NewerSchema { found: i64, known: usize },
}

pub const DECODER_LOG_LIMIT_DEFAULT: u32 = 200;
pub const DECODER_LOG_LIMIT_MAX: u32 = sdrmm_wire::MAX_DECODER_LOG_ROWS;

pub const DECODER_LOG_EXPORT_MAX: u32 = 100_000;

const IMPORT_COPY_LIMIT: u32 = 999;

const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

const MIGRATIONS: &[&str] = &[
    "
    CREATE TABLE presets (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL,
        created_at TEXT NOT NULL,
        device_id TEXT NOT NULL,
        snapshot TEXT NOT NULL
    );
    CREATE TABLE bookmarks (
        id INTEGER PRIMARY KEY,
        label TEXT NOT NULL,
        freq_hz REAL NOT NULL,
        mode TEXT,
        grp TEXT
    );
    ",
    "
    CREATE TABLE recordings (
        id INTEGER PRIMARY KEY,
        stem TEXT NOT NULL UNIQUE,
        created_at TEXT NOT NULL,
        device_label TEXT NOT NULL,
        center_hz REAL NOT NULL,
        sample_rate REAL NOT NULL,
        samples INTEGER NOT NULL,
        bytes INTEGER NOT NULL
    );
    ",
    "
    CREATE TABLE decoder_log (
        id INTEGER PRIMARY KEY,
        at TEXT NOT NULL,
        device_set INTEGER NOT NULL,
        channel INTEGER NOT NULL,
        kind TEXT NOT NULL,
        freq_hz REAL NOT NULL,
        station TEXT,
        summary TEXT NOT NULL,
        event TEXT NOT NULL
    );
    -- (at, id) is the sort key of every read, so this index covers both the unfiltered
    -- newest-first page and the since/until range scans without a sort step.
    CREATE INDEX decoder_log_at ON decoder_log (at DESC, id DESC);
    -- `kind` is the only selective equality filter (the UI shows one decoder at a time);
    -- pairing it with the sort key keeps a filtered page off a full scan. `device_set` is
    -- deliberately unindexed, a handful of distinct values never beats a scan, and `q` is
    -- a substring match no B-tree can serve.
    CREATE INDEX decoder_log_kind_at ON decoder_log (kind, at DESC, id DESC);
    ",
    "
    CREATE TABLE workspaces (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL UNIQUE,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        revision INTEGER NOT NULL,
        -- Denormalized from the snapshot so the switcher never parses a layout blob: a row
        -- whose JSON this build cannot read must break opening that one workspace, never the
        -- list that would let the user switch away from it.
        tabs INTEGER NOT NULL,
        snapshot TEXT NOT NULL
    );
    -- One active workspace is an invariant, so the schema holds it: a per-row `active` flag
    -- makes \"two rows true\" representable, and something would eventually write it.
    CREATE TABLE active_workspace (
        id INTEGER PRIMARY KEY CHECK (id = 0),
        workspace_id INTEGER
    );
    INSERT INTO active_workspace (id, workspace_id) VALUES (0, NULL);
    ",
    "
    -- M7, the canvas (CANVAS §8 phase ⑤). A stored M6 workspace is a tabs-and-dockview tree the
    -- patch model cannot express, so the rows go rather than a converter nobody would want: the
    -- next open re-seeds the starter workspace.
    DELETE FROM workspaces;
    UPDATE active_workspace SET workspace_id = NULL;
    ALTER TABLE workspaces RENAME COLUMN tabs TO nodes;
    ",
    "
    -- Where a workspace is tuned, as opposed to what it is made of (). Its own table and
    -- not a column on `workspaces` because the writers are different: the canvas re-persists
    -- the layout under a revision check on every arrangement gesture, while this row is written
    -- by the server from the engine's own snapshot. Sharing a row would make an operator nudging
    -- a node while the dial moves a 409.
    CREATE TABLE station_state (
        workspace_id INTEGER PRIMARY KEY,
        updated_at TEXT NOT NULL,
        state TEXT NOT NULL
    );
    ",
    "
    -- `station` was the old name for what a workspace holds; the word now means only a
    -- transmitting station on the air (RDS, AIS, APRS). Renamed rather than recreated so a
    -- database keeps where its radios were tuned.
    ALTER TABLE station_state RENAME TO workspace_state;
    ",
    "
    -- A preset covers the whole workspace now (`PresetSnapshot` v2). A stored v1 row is one
    -- radio's settings and names no workspace, so there is nothing to say which of a patch's
    -- radios it meant: the rows go, like the M6 workspaces above, rather than a converter that
    -- would guess. `device_id` goes with them, replaced by the radio *count* the switcher shows.
    DELETE FROM presets;
    ALTER TABLE presets DROP COLUMN device_id;
    ALTER TABLE presets ADD COLUMN devices INTEGER NOT NULL DEFAULT 0;
    ",
    "
    -- The durable half of a row's origin. `channel` is an engine id, allocated per run and
    -- reused (CANVAS §3), so a decoder-log node scoped by it would be handed another node's
    -- history after a restart. The patch node id is stable for the node's life, which is what
    -- the scope needs, and null on every row written before this column, which is why the
    -- query keeps the (device_set, channel) pair as the fallback for exactly those rows.
    ALTER TABLE decoder_log ADD COLUMN node TEXT;
    -- Paired with the sort key like `kind`, and for the same reason: a wire-scoped page is the
    -- common read now, and it must not be a full scan.
    CREATE INDEX decoder_log_node_at ON decoder_log (node, at DESC, id DESC);
    ",
    "
    -- Which workspace's binding produced `node`. A node id is an identity only inside one
    -- workspace: templates author theirs as slugs (`ch0`, `log`) and `merge_patch` makes them
    -- unique only within the workspace it merges into, so two workspaces built from templates
    -- hold the same ids, and a log node scoped on the id alone is handed the other workspace's
    -- history. Null on rows written before this column, which the scope reads as unattributable
    -- rather than as a match for every workspace.
    ALTER TABLE decoder_log ADD COLUMN workspace INTEGER;
    ",
    "
    -- Undo/redo for the canvas. One list per workspace and not per connection: every client
    -- draws the same arrangement, so a per-browser history would let two of them undo past each
    -- other's work and each believe it had won.
    CREATE TABLE workspace_history (
        workspace_id INTEGER NOT NULL,
        -- Monotonic per workspace. Entries are states, not deltas: the same shape the row
        -- itself is stored in, so restoring one is a copy rather than an inverse operation
        -- nothing else in the app knows how to compute.
        seq INTEGER NOT NULL,
        created_at TEXT NOT NULL,
        snapshot TEXT NOT NULL,
        PRIMARY KEY (workspace_id, seq)
    );
    -- Which entry the row's own snapshot is. Zero until the first edit records one, which is
    -- also what every workspace stored before this table reads as.
    ALTER TABLE workspaces ADD COLUMN history_at INTEGER NOT NULL DEFAULT 0;
    ",
    "
    -- Undo reaches the dial, not only the drawing. `state` is the workspace's settings as they
    -- stood at that entry, null on an entry that left them alone, which is every entry written
    -- before this column, and every arrangement gesture after it. An entry with no state of its
    -- own reads the nearest one behind it, so a layout step between two dial moves does not
    -- pretend the dial went back. `node` names whose dial moved, so a drag that lands a hundred
    -- patches coalesces into the one step the operator made.
    ALTER TABLE workspace_history ADD COLUMN state TEXT;
    ALTER TABLE workspace_history ADD COLUMN node TEXT;
    ",
    "
    -- What an operator wrote on a recording. Mirrored here from the SigMF metadata, which is
    -- where it is stored: the pair on disk is the truth every reconcile re-reads, so an
    -- annotation travels with a downloaded archive and survives this database being thrown away.
    ALTER TABLE recordings ADD COLUMN tags TEXT NOT NULL DEFAULT '[]';
    ALTER TABLE recordings ADD COLUMN note TEXT;
    ",
    "
    CREATE TABLE arrays (
        key TEXT PRIMARY KEY,
        definition TEXT NOT NULL
    );
    ",
    "
    -- An array is drawn on the canvas now, so the bank of radios lives in the patch that uses it
    -- rather than in a table nothing else refers to.
    DROP TABLE arrays;
    ",
    "
    CREATE TABLE cps_users (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL UNIQUE,
        callsign TEXT,
        dmr_id INTEGER,
        note TEXT,
        created_at TEXT NOT NULL
    );
    CREATE TABLE cps_devices (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL UNIQUE,
        model_id TEXT NOT NULL,
        port TEXT,
        serial_number TEXT,
        firmware TEXT,
        owner_id INTEGER REFERENCES cps_users(id) ON DELETE SET NULL,
        note TEXT,
        created_at TEXT NOT NULL
    );
    CREATE TABLE cps_codeplugs (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL,
        model_id TEXT NOT NULL,
        device_id INTEGER REFERENCES cps_devices(id) ON DELETE SET NULL,
        user_id INTEGER REFERENCES cps_users(id) ON DELETE SET NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        codeplug TEXT NOT NULL,
        -- The raw bytes the radio handed over. A write patches this image rather than building
        -- one from scratch, so settings the generic model does not cover survive the round trip.
        image BLOB
    );
    CREATE INDEX cps_codeplugs_model ON cps_codeplugs (model_id, updated_at DESC);
    ",
    "
    -- The name an operator gave a recording, kept beside its tags and note and mirrored from the
    -- same SigMF metadata. Null is a recording nobody has named, which is every one taken before
    -- this column.
    ALTER TABLE recordings ADD COLUMN name TEXT;
    ",
    "
    CREATE TABLE decoder_log_sinks (
        sink TEXT NOT NULL,
        at TEXT NOT NULL,
        entry INTEGER NOT NULL,
        PRIMARY KEY (sink, at, entry)
    ) WITHOUT ROWID;
    CREATE INDEX decoder_log_sinks_entry ON decoder_log_sinks (entry);
    CREATE TRIGGER decoder_log_sinks_gc AFTER DELETE ON decoder_log
    BEGIN
        DELETE FROM decoder_log_sinks WHERE entry = OLD.id;
    END;
    ",
    "ALTER TABLE decoder_log ADD COLUMN origin TEXT;",
    "DELETE FROM decoder_log WHERE kind = 'subghz';",
    "
    CREATE TABLE saved_radios (
        id INTEGER PRIMARY KEY,
        device_id TEXT NOT NULL UNIQUE,
        label TEXT NOT NULL
    );
    ",
    "
    CREATE TABLE radio_calibrations (
        radio TEXT PRIMARY KEY,
        ppm REAL,
        offset_hz REAL
    ) WITHOUT ROWID;
    ",
    "
    CREATE TABLE remote_access (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        device_id TEXT NOT NULL,
        relay_url TEXT NOT NULL,
        key BLOB NOT NULL,
        paired_at TEXT NOT NULL
    );
    ",
    "DELETE FROM decoder_log WHERE kind = 'radar';",
    "
    CREATE TABLE workspace_notices (
        id INTEGER PRIMARY KEY,
        workspace_id INTEGER NOT NULL,
        created_at TEXT NOT NULL,
        notice TEXT NOT NULL
    );
    CREATE INDEX workspace_notices_workspace ON workspace_notices (workspace_id);
    ",
    "
    CREATE TABLE phones (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        platform TEXT NOT NULL,
        secret_sha256 BLOB NOT NULL,
        created_at TEXT NOT NULL,
        last_seen TEXT
    );
    ",
    "
    CREATE TABLE phone_offers (
        id TEXT PRIMARY KEY,
        code TEXT NOT NULL,
        name TEXT,
        created_at TEXT NOT NULL,
        expires_at TEXT NOT NULL,
        failures INTEGER NOT NULL DEFAULT 0,
        state TEXT NOT NULL,
        phone TEXT
    );
    ",
    "
    CREATE TABLE server_meta (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) WITHOUT ROWID;
    ",
    "
    CREATE TABLE array_calibrations (
        lanes TEXT NOT NULL,
        sample_rate REAL NOT NULL,
        center_hz REAL NOT NULL,
        record TEXT NOT NULL,
        saved_at TEXT NOT NULL,
        PRIMARY KEY (lanes, sample_rate, center_hz)
    ) WITHOUT ROWID;
    ",
    "ALTER TABLE recordings ADD COLUMN lanes INTEGER NOT NULL DEFAULT 1;",
    "DELETE FROM decoder_log WHERE kind = 'broadcast';",
    "
    ALTER TABLE workspace_history ADD COLUMN revision INTEGER;
    ALTER TABLE workspace_history ADD COLUMN author TEXT;
    ALTER TABLE workspace_history ADD COLUMN kind TEXT NOT NULL DEFAULT 'edit';
    ALTER TABLE workspace_history ADD COLUMN undone_by INTEGER;
    DELETE FROM workspace_history WHERE seq > (
        SELECT history_at FROM workspaces WHERE workspaces.id = workspace_history.workspace_id
    );
    UPDATE workspace_history SET kind = 'base', revision = (
        SELECT revision FROM workspaces WHERE workspaces.id = workspace_history.workspace_id
    ) WHERE seq = (
        SELECT history_at FROM workspaces WHERE workspaces.id = workspace_history.workspace_id
    );
    ALTER TABLE workspaces DROP COLUMN history_at;
    ",
    "
    CREATE TABLE nanovna_antennas (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL UNIQUE COLLATE NOCASE,
        notes TEXT NOT NULL DEFAULT '',
        created_at TEXT NOT NULL
    );
    CREATE TABLE nanovna_measurements (
        id INTEGER PRIMARY KEY,
        antenna_id INTEGER NOT NULL REFERENCES nanovna_antennas(id) ON DELETE CASCADE,
        label TEXT NOT NULL,
        note TEXT NOT NULL DEFAULT '',
        instrument TEXT,
        created_at TEXT NOT NULL,
        start_hz INTEGER NOT NULL,
        stop_hz INTEGER NOT NULL,
        point_count INTEGER NOT NULL,
        best_hz INTEGER,
        best_vswr REAL,
        points TEXT NOT NULL
    );
    CREATE INDEX nanovna_measurements_antenna ON nanovna_measurements (antenna_id, created_at DESC);
    ",
    "
    -- Foreign keys are enforced from now on, so the rows that outlived their parent while the
    -- pragma was off are cleared before anything tries to write them again.
    UPDATE cps_devices SET owner_id = NULL
        WHERE owner_id NOT IN (SELECT id FROM cps_users);
    UPDATE cps_codeplugs SET device_id = NULL
        WHERE device_id NOT IN (SELECT id FROM cps_devices);
    UPDATE cps_codeplugs SET user_id = NULL
        WHERE user_id NOT IN (SELECT id FROM cps_users);
    DELETE FROM nanovna_measurements
        WHERE antenna_id NOT IN (SELECT id FROM nanovna_antennas);
    ",
    "
    CREATE TABLE secrets (
        id TEXT PRIMARY KEY,
        value TEXT NOT NULL,
        updated_at TEXT NOT NULL
    ) WITHOUT ROWID;
    ",
    "
    CREATE TABLE chat_accounts (
        id TEXT PRIMARY KEY,
        body TEXT NOT NULL,
        updated_at TEXT NOT NULL
    );
    ",
    "
    CREATE TABLE sessions (
        id_sha256 BLOB PRIMARY KEY,
        subject TEXT NOT NULL,
        name TEXT NOT NULL,
        email TEXT,
        role TEXT NOT NULL,
        id_token TEXT,
        expires_at TEXT NOT NULL
    ) WITHOUT ROWID;
    ",
    "ALTER TABLE chat_accounts RENAME TO accounts;",
    "
    ALTER TABLE workspaces ADD COLUMN upgraded TEXT;
    CREATE TRIGGER workspaces_unmark AFTER UPDATE OF snapshot ON workspaces
    WHEN NEW.snapshot IS NOT OLD.snapshot
    BEGIN
        UPDATE workspaces SET upgraded = NULL WHERE id = NEW.id;
    END;
    ",
    "
    ALTER TABLE workspace_history ADD COLUMN upgraded TEXT;
    CREATE TRIGGER workspace_history_unmark AFTER UPDATE OF snapshot, state ON workspace_history
    WHEN NEW.snapshot IS NOT OLD.snapshot OR NEW.state IS NOT OLD.state
    BEGIN
        UPDATE workspace_history SET upgraded = NULL
        WHERE workspace_id = NEW.workspace_id AND seq = NEW.seq;
    END;
    ALTER TABLE workspace_state ADD COLUMN upgraded TEXT;
    CREATE TRIGGER workspace_state_unmark AFTER UPDATE OF state ON workspace_state
    WHEN NEW.state IS NOT OLD.state
    BEGIN
        UPDATE workspace_state SET upgraded = NULL WHERE workspace_id = NEW.workspace_id;
    END;
    ",
    "
    CREATE TABLE sky_readings (
        id INTEGER PRIMARY KEY,
        workspace_id INTEGER NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
        node TEXT NOT NULL,
        taken_at TEXT NOT NULL,
        reading TEXT NOT NULL
    );
    CREATE INDEX sky_readings_node ON sky_readings (workspace_id, node, id);
    ",
    "
    ALTER TABLE decoder_log ADD COLUMN repeats INTEGER NOT NULL DEFAULT 1;
    CREATE INDEX decoder_log_node ON decoder_log (node, id);
    ",
    "
    CREATE TABLE atlas_books (
        workspace_id INTEGER NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
        node TEXT NOT NULL,
        saved_at TEXT NOT NULL,
        book TEXT NOT NULL,
        PRIMARY KEY (workspace_id, node)
    );
    ",
    "
    -- What a radio was last written with, to tell when the codeplug its group shares moved on.
    ALTER TABLE cps_devices ADD COLUMN written TEXT;
    ALTER TABLE cps_devices ADD COLUMN written_at TEXT;
    CREATE TABLE cps_groups (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL UNIQUE,
        codeplug_id INTEGER REFERENCES cps_codeplugs(id) ON DELETE SET NULL,
        created_at TEXT NOT NULL
    );
    CREATE TABLE cps_group_radios (
        group_id INTEGER NOT NULL REFERENCES cps_groups(id) ON DELETE CASCADE,
        device_id INTEGER NOT NULL REFERENCES cps_devices(id) ON DELETE CASCADE,
        PRIMARY KEY (group_id, device_id)
    ) WITHOUT ROWID;
    ",
];

const SERVER_ID_KEY: &str = "server_id";

const LEGACY_CHAT_OUTPUT: &str = "chat_output";
const LEGACY_CALL_BUFFER: &str = "call_buffer";
const LEGACY_SIGNAL_FINDER: &str = "signal_finder";

/// A settings change as the history records it: whose dial moved, and where the workspace stood
/// on either side of the move.
pub struct SettingsStep<'a> {
    pub node: &'a str,
    pub before: &'a WorkspaceState,
    pub after: &'a WorkspaceState,
}

/// A preset read from the store, beside the stored choices the read had to move.
pub struct LoadedPreset {
    pub snapshot: PresetSnapshot,
    pub moved: Vec<MovedPresetChoices>,
}

/// The fields of one preset channel whose stored choice its form no longer offers: the
/// channel at `channel` under the radio the preset drew as `device`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovedPresetChoices {
    pub device: String,
    pub channel: usize,
    pub fields: Vec<String>,
}

/// A workspace after an undo or a redo, with the settings the step reached as they are now
/// stored: `None` when the step only rearranged the canvas and the radios should be left
/// where they are.
pub struct SteppedWorkspace {
    pub detail: WorkspaceDetail,
    pub settings: Option<WorkspaceState>,
}

#[derive(Clone)]
pub struct RecordingRow {
    pub stem: String,
    pub name: Option<String>,
    pub created_at: String,
    pub device_label: String,
    pub center_hz: f64,
    pub sample_rate: f64,
    pub samples: u64,
    pub bytes: u64,
    pub tags: Vec<String>,
    pub note: Option<String>,
    pub lanes: u32,
}

pub struct Store {
    /// Reads the decoder log beside `conn`, so a scan of a long log holds up no other call. None
    /// where a second connection cannot, as in memory. Declared first to close first: `conn` then
    /// folds the write-ahead log back in.
    log_reader: Option<Mutex<Connection>>,
    conn: Mutex<Connection>,
    run_start: String,
    server_id: std::sync::Arc<str>,
    secret_changes: tokio::sync::watch::Sender<u64>,
    account_changes: tokio::sync::watch::Sender<u64>,
    seen_recordings: seen_recordings::SeenRecordings,
}

impl Store {
    /// Whether this build can read the database at `path`. It upgrades nothing, so it may run
    /// before the plugins load.
    pub fn check_schema(path: &Path) -> Result<(), StoreError> {
        private::restrict(path);
        migrations_done(&Connection::open(path)?).map(drop)
    }

    pub fn open(path: Option<&Path>) -> Result<Self, StoreError> {
        let conn = match path {
            Some(path) => {
                private::restrict(path);
                Connection::open(path)?
            }
            None => Connection::open_in_memory()?,
        };
        share_with_other_processes(&conn)?;
        migrate(&conn)?;
        audio_fx_lift::lift_audio_chains(&conn)?;
        coherent_break::break_old_snapshots(&conn)?;
        steps::upgrade_stored(&conn)?;
        legacy_logins::lift_stored(&conn)?;
        secrets::collect(&conn)?;
        let server_id = ensure_server_id(&conn)?.into();
        let store = Self {
            log_reader: open_log_reader(path, &conn)?,
            conn: Mutex::new(conn),
            run_start: now_rfc3339(),
            server_id,
            secret_changes: tokio::sync::watch::Sender::new(0),
            account_changes: tokio::sync::watch::Sender::new(0),
            seen_recordings: seen_recordings::SeenRecordings::default(),
        };
        store.seed_workspaces()?;
        Ok(store)
    }

    pub(crate) fn server_id(&self) -> std::sync::Arc<str> {
        self.server_id.clone()
    }

    pub fn create_preset(&self, name: &str, snapshot: &PresetSnapshot) -> Result<i64, StoreError> {
        let json = serde_json::to_string(snapshot)?;
        let devices = u32::try_from(snapshot.devices.len()).unwrap_or(u32::MAX);
        let conn = self.lock();
        conn.execute(
            "INSERT INTO presets (name, created_at, devices, snapshot) VALUES (?1, ?2, ?3, ?4)",
            params![name, now_rfc3339(), devices, json],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn list_presets(&self) -> Result<Vec<PresetInfo>, StoreError> {
        let conn = self.lock();
        let mut stmt =
            conn.prepare("SELECT id, name, created_at, devices FROM presets ORDER BY id")?;
        let rows = stmt.query_map([], |row| {
            Ok(PresetInfo {
                id: row.get(0)?,
                name: row.get(1)?,
                created_at: row.get(2)?,
                devices: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn preset_snapshot(&self, id: i64) -> Result<PresetSnapshot, StoreError> {
        self.load_preset(id).map(|loaded| loaded.snapshot)
    }

    /// The preset as it enters a workspace: stored choices a form no longer offers moved onto
    /// ones it does, each named in `moved`, and every channel held as its decoder shapes it.
    pub fn load_preset(&self, id: i64) -> Result<LoadedPreset, StoreError> {
        let json: String = self
            .lock()
            .query_row(
                "SELECT snapshot FROM presets WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::PresetNotFound(id))?;
        let mut snapshot: PresetSnapshot = serde_json::from_str(&json)?;
        let mut moved = Vec::new();
        for device in &mut snapshot.devices {
            if let Some(migrated) = migrated_recording_device_id(&device.device_id)
                .or_else(|| steps::migrated_generator_device_id(&device.device_id))
            {
                device.device_id = migrated;
            }
            for (index, channel) in device.channels.iter_mut().enumerate() {
                let params = &mut channel.params;
                let fields = steps::snap_choices(&params.type_id, &mut params.settings);
                steps::shape_params(params);
                if !fields.is_empty() {
                    moved.push(MovedPresetChoices {
                        device: device.node.clone(),
                        channel: index,
                        fields,
                    });
                }
            }
        }
        Ok(LoadedPreset { snapshot, moved })
    }

    pub fn delete_preset(&self, id: i64) -> Result<(), StoreError> {
        let deleted = self
            .lock()
            .execute("DELETE FROM presets WHERE id = ?1", params![id])?;
        if deleted == 0 {
            return Err(StoreError::PresetNotFound(id));
        }
        Ok(())
    }

    pub fn create_bookmark(&self, req: &CreateBookmarkRequest) -> Result<i64, StoreError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO bookmarks (label, freq_hz, mode, grp) VALUES (?1, ?2, ?3, ?4)",
            params![req.label, req.freq_hz, req.mode, req.group],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn list_bookmarks(&self) -> Result<Vec<Bookmark>, StoreError> {
        let conn = self.lock();
        let mut stmt =
            conn.prepare("SELECT id, label, freq_hz, mode, grp FROM bookmarks ORDER BY id")?;
        let rows = stmt.query_map([], |row| {
            Ok(Bookmark {
                id: row.get(0)?,
                label: row.get(1)?,
                freq_hz: row.get(2)?,
                mode: row.get(3)?,
                group: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn delete_bookmark(&self, id: i64) -> Result<(), StoreError> {
        let deleted = self
            .lock()
            .execute("DELETE FROM bookmarks WHERE id = ?1", params![id])?;
        if deleted == 0 {
            return Err(StoreError::BookmarkNotFound(id));
        }
        Ok(())
    }

    pub fn save_radio(&self, req: &SaveRadioRequest) -> Result<i64, StoreError> {
        Ok(self.lock().query_row(
            "INSERT INTO saved_radios (device_id, label) VALUES (?1, ?2) \
             ON CONFLICT(device_id) DO UPDATE SET label = excluded.label RETURNING id",
            params![req.device_id, req.label],
            |row| row.get(0),
        )?)
    }

    pub fn list_saved_radios(&self) -> Result<Vec<SavedRadio>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, device_id, label FROM saved_radios ORDER BY label COLLATE NOCASE, id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(SavedRadio {
                id: row.get(0)?,
                device_id: row.get(1)?,
                label: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn delete_saved_radio(&self, id: i64) -> Result<(), StoreError> {
        let deleted = self
            .lock()
            .execute("DELETE FROM saved_radios WHERE id = ?1", params![id])?;
        if deleted == 0 {
            return Err(StoreError::SavedRadioNotFound(id));
        }
        Ok(())
    }

    pub fn radio_calibration(&self, radio: &str) -> Result<DeviceSettings, StoreError> {
        Ok(self
            .lock()
            .query_row(
                "SELECT ppm, offset_hz FROM radio_calibrations WHERE radio = ?1",
                params![radio],
                |row| {
                    Ok(DeviceSettings {
                        ppm: row.get(0)?,
                        offset_hz: row.get(1)?,
                        ..DeviceSettings::default()
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
    }

    pub fn put_radio_calibration(
        &self,
        radio: &str,
        calibration: &DeviceSettings,
    ) -> Result<(), StoreError> {
        self.lock().execute(
            "INSERT INTO radio_calibrations (radio, ppm, offset_hz) VALUES (?1, ?2, ?3) \
             ON CONFLICT(radio) DO UPDATE SET ppm = excluded.ppm, offset_hz = excluded.offset_hz",
            params![radio, calibration.ppm, calibration.offset_hz],
        )?;
        Ok(())
    }

    /// Brings the index to `rows` in one transaction. A row that matches its stored copy is
    /// not rewritten, and stems missing from `rows` are dropped.
    pub fn sync_recordings(&self, rows: &[RecordingRow]) -> Result<(), StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        for row in rows {
            upsert_recording_row(&tx, row)?;
        }
        let kept: Vec<&str> = rows.iter().map(|row| row.stem.as_str()).collect();
        prune_recording_rows(&tx, &kept)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn seen_recordings(&self) -> &seen_recordings::SeenRecordings {
        &self.seen_recordings
    }

    #[cfg(test)]
    pub(crate) fn upsert_recording(&self, row: &RecordingRow) -> Result<(), StoreError> {
        upsert_recording_row(&self.lock(), row)
    }

    pub fn list_recordings(&self) -> Result<Vec<RecordingInfo>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, stem, created_at, device_label, center_hz, sample_rate, samples, bytes, \
             tags, note, name, lanes FROM recordings ORDER BY id",
        )?;
        let rows = stmt.query_map([], |row| {
            let stem: String = row.get(1)?;
            let sample_rate: f64 = row.get(5)?;
            let samples = row.get::<_, i64>(6)? as u64;
            Ok(RecordingInfo {
                id: row.get(0)?,
                device_id: format!("{}:{stem}", DeviceBackend::RECORDING),
                file: stem,
                name: row.get(10)?,
                created_at: row.get(2)?,
                device_label: row.get(3)?,
                center_hz: row.get(4)?,
                sample_rate,
                samples,
                bytes: row.get::<_, i64>(7)? as u64,
                duration_s: if sample_rate > 0.0 {
                    samples as f64 / sample_rate
                } else {
                    0.0
                },
                tags: serde_json::from_str(&row.get::<_, String>(8)?).map_err(|err| {
                    rusqlite::Error::FromSqlConversionFailure(
                        8,
                        rusqlite::types::Type::Text,
                        Box::new(err),
                    )
                })?,
                note: row.get(9)?,
                lanes: row.get(11)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn recording_stem(&self, id: i64) -> Result<String, StoreError> {
        self.lock()
            .query_row(
                "SELECT stem FROM recordings WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::RecordingNotFound(id))
    }

    pub fn delete_recording(&self, id: i64) -> Result<(), StoreError> {
        let deleted = self
            .lock()
            .execute("DELETE FROM recordings WHERE id = ?1", params![id])?;
        if deleted == 0 {
            return Err(StoreError::RecordingNotFound(id));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn prune_recordings(&self, keep_stems: &[String]) -> Result<(), StoreError> {
        let kept: Vec<&str> = keep_stems.iter().map(String::as_str).collect();
        prune_recording_rows(&self.lock(), &kept)
    }

    pub(crate) fn insert_decoder_events(
        &self,
        records: &[impl Borrow<Routed>],
    ) -> Result<usize, StoreError> {
        if records.is_empty() {
            return Ok(0);
        }
        let conn = self.lock();
        let conn = Relaxed::over(&conn)?;
        let tx = conn.unchecked_transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO decoder_log (at, device_set, channel, workspace, node, kind, \
                 freq_hz, station, summary, event, origin) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )?;
            let mut mark = tx.prepare_cached(
                "INSERT INTO decoder_log_sinks (sink, at, entry) VALUES (?1, ?2, ?3)",
            )?;
            let mut newest = tx.prepare_cached(
                "SELECT id, (julianday(?5) - julianday(at)) * 86400.0 FROM decoder_log \
                 WHERE node IS ?1 AND kind = ?2 AND summary = ?3 AND freq_hz = ?4 \
                 ORDER BY id DESC LIMIT 1",
            )?;
            let mut again = tx.prepare_cached(
                "UPDATE decoder_log SET at = ?1, event = ?2, repeats = repeats + 1 WHERE id = ?3",
            )?;
            let mut unmark = tx.prepare_cached("DELETE FROM decoder_log_sinks WHERE entry = ?1")?;
            for routed in records {
                let routed = routed.borrow();
                let record = &routed.record;
                let at = normalize_timestamp(&record.at)?;
                let view = record
                    .view
                    .as_ref()
                    .map_or_else(|| Cow::Owned(record.event.present()), Cow::Borrowed);
                let kind = record.event.kind();
                let kind = kind.as_str();
                let event = serde_json::to_string(&record.event)?;
                let ambient = view.duration_ms.is_none() && view.clip.is_none();
                let said_again = newest
                    .query_row(
                        params![routed.source, kind, view.summary, record.freq_hz, at],
                        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<f64>>(1)?)),
                    )
                    .optional()?
                    .filter(|(_, age)| {
                        ambient && age.is_some_and(|age| (0.0..LOG_REPEAT_WINDOW_S).contains(&age))
                    })
                    .map(|(id, _)| id);
                let entry = if let Some(id) = said_again {
                    again.execute(params![at, event, id])?;
                    unmark.execute(params![id])?;
                    id
                } else {
                    stmt.execute(params![
                        at,
                        record.device_set,
                        record.channel,
                        routed.workspace,
                        routed.source,
                        kind,
                        record.freq_hz,
                        view.entity,
                        view.summary,
                        event,
                        record
                            .origin
                            .as_ref()
                            .map(serde_json::to_string)
                            .transpose()?,
                    ])?;
                    tx.last_insert_rowid()
                };
                for sink in &record.sinks {
                    mark.execute(params![sink, at, entry])?;
                }
            }
        }
        tx.commit()?;
        Ok(records.len())
    }

    fn decoder_log_predicate(
        &self,
        filter: &DecoderLogQuery,
    ) -> Result<DecoderLogPredicate, StoreError> {
        let workspace = self.active_workspace_id()?;
        let named = match (filter.q.as_deref(), workspace) {
            (Some(q), Some(id)) => self.nodes_named(id, q)?,
            _ => Vec::new(),
        };
        DecoderLogPredicate::build(filter, workspace, &self.run_start, &named)
    }

    /// Nodes of workspace `id` whose operator-given name holds `q`, ignoring case.
    fn nodes_named(&self, id: i64, q: &str) -> Result<Vec<String>, StoreError> {
        let conn = self.lock();
        let graph = read_row(&conn, id)?.snapshot(&conn, id)?.graph;
        let q = q.to_lowercase();
        Ok(graph
            .nodes
            .into_iter()
            .filter(|node| {
                node.label
                    .as_deref()
                    .is_some_and(|label| label.to_lowercase().contains(&q))
            })
            .map(|node| node.id)
            .collect())
    }

    pub fn query_decoder_log(
        &self,
        filter: &DecoderLogQuery,
    ) -> Result<(Vec<DecoderLogEntry>, u64), StoreError> {
        let limit = filter
            .limit
            .unwrap_or(DECODER_LOG_LIMIT_DEFAULT)
            .min(DECODER_LOG_LIMIT_MAX);
        let predicate = self.decoder_log_predicate(filter)?;
        self.read_log(|conn| {
            let total: i64 = conn.query_row(
                &format!(
                    "SELECT COUNT(*) FROM {}{}",
                    predicate.from, predicate.clause
                ),
                params_from_iter(&predicate.params),
                |row| row.get(0),
            )?;
            let entries = select_decoder_log(conn, &predicate, limit)?;
            Ok((entries, total.max(0).unsigned_abs()))
        })
    }

    pub fn export_decoder_log(
        &self,
        filter: &DecoderLogQuery,
    ) -> Result<Vec<DecoderLogEntry>, StoreError> {
        let predicate = self.decoder_log_predicate(filter)?;
        self.read_log(|conn| select_decoder_log(conn, &predicate, DECODER_LOG_EXPORT_MAX))
    }

    pub fn delete_decoder_log(&self, filter: &DecoderLogQuery) -> Result<u64, StoreError> {
        let predicate = self.decoder_log_predicate(filter)?;
        if let Some(sink) = &filter.sink {
            self.unmark_decoder_log(sink, &predicate)
        } else {
            let deleted = self.lock().execute(
                &format!(
                    "DELETE FROM decoder_log WHERE id IN (SELECT decoder_log.id FROM {}{})",
                    predicate.from, predicate.clause
                ),
                params_from_iter(&predicate.params),
            )?;
            Ok(deleted as u64)
        }
    }

    /// Clears `sink`'s rows. A row other sinks hold stays, a contact only while a Decoder log
    /// does: nothing else could clear it, and no prune takes it.
    fn unmark_decoder_log(
        &self,
        sink: &str,
        predicate: &DecoderLogPredicate,
    ) -> Result<u64, StoreError> {
        let mut conn = self.lock();
        let logs = serde_json::to_string(&decoder_logs(&conn)?)?;
        let tx = conn.transaction()?;
        tx.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS unmarking (id INTEGER PRIMARY KEY); \
             DELETE FROM temp.unmarking;",
        )?;
        tx.execute(
            &format!(
                "INSERT OR IGNORE INTO temp.unmarking SELECT decoder_log.id FROM {}{}",
                predicate.from, predicate.clause
            ),
            params_from_iter(&predicate.params),
        )?;
        let removed = tx.execute(
            "DELETE FROM decoder_log_sinks \
             WHERE sink = ?1 AND entry IN (SELECT id FROM temp.unmarking)",
            params![sink],
        )?;
        tx.execute(
            "DELETE FROM decoder_log WHERE id IN (SELECT id FROM temp.unmarking) AND NOT EXISTS \
             (SELECT 1 FROM decoder_log_sinks AS m WHERE m.entry = decoder_log.id \
             AND (decoder_log.kind <> ?1 OR m.sink IN (SELECT value FROM json_each(?2))))",
            params![EventKind::CONTACT.as_str(), logs],
        )?;
        tx.execute_batch("DELETE FROM temp.unmarking;")?;
        tx.commit()?;
        Ok(removed as u64)
    }

    /// Contacts stay until cleared: the log is the operator's logbook.
    pub fn prune_decoder_log_before(&self, cutoff: &str) -> Result<u64, StoreError> {
        let conn = self.lock();
        let dropped = Relaxed::over(&conn)?.execute(
            "DELETE FROM decoder_log WHERE at < ?1 AND kind <> ?2",
            params![normalize_timestamp(cutoff)?, EventKind::CONTACT.as_str()],
        )?;
        Ok(dropped as u64)
    }

    /// Drops the oldest rows over the budget, counted by id so no row is read to find the cut.
    /// Ids a clear left empty count as rows, so it may keep fewer than `max_rows`, never more.
    /// Contacts stay until cleared: the log is the operator's logbook.
    pub fn prune_decoder_log(&self, max_rows: u64) -> Result<u64, StoreError> {
        let conn = self.lock();
        let dropped = Relaxed::over(&conn)?.execute(
            "DELETE FROM decoder_log WHERE id <= (SELECT max(id) FROM decoder_log) - ?1 \
             AND kind <> ?2",
            params![
                i64::try_from(max_rows).unwrap_or(i64::MAX),
                EventKind::CONTACT.as_str()
            ],
        )?;
        Ok(dropped as u64)
    }

    pub fn list_workspaces(&self) -> Result<WorkspacesResponse, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, name, created_at, updated_at, revision, nodes FROM workspaces ORDER BY id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(WorkspaceInfo {
                id: row.get(0)?,
                name: row.get(1)?,
                created_at: row.get(2)?,
                updated_at: row.get(3)?,
                revision: row.get::<_, i64>(4)?.unsigned_abs(),
                nodes: row.get(5)?,
            })
        })?;
        let workspaces: Vec<WorkspaceInfo> = rows.collect::<Result<_, _>>()?;
        Ok(WorkspacesResponse {
            workspaces,
            active: active_workspace(&conn)?,
        })
    }

    pub fn workspace(&self, id: i64) -> Result<WorkspaceDetail, StoreError> {
        self.workspace_for(id, None)
    }

    pub fn workspace_for(
        &self,
        id: i64,
        author: Option<&str>,
    ) -> Result<WorkspaceDetail, StoreError> {
        let conn = self.lock();
        read_workspace(&conn, id, author)
    }

    pub fn create_workspace(
        &self,
        name: &str,
        snapshot: &WorkspaceSnapshot,
    ) -> Result<i64, StoreError> {
        validate_name(name)?;
        let snapshot = settled(snapshot.clone());
        snapshot.validate_against(&sdrmm_decoder::descriptors())?;
        let conn = self.lock();
        let json = serde_json::to_string(&snapshot)?;
        let now = now_rfc3339();
        conn.execute(
            "INSERT INTO workspaces (name, created_at, updated_at, revision, nodes, snapshot) \
             VALUES (?1, ?2, ?2, 1, ?3, ?4)",
            params![name, now, snapshot.graph.nodes.len() as i64, json],
        )
        .map_err(|err| name_taken(err, name))?;
        Ok(conn.last_insert_rowid())
    }

    pub fn export_workspace(&self, id: i64) -> Result<WorkspaceExport, StoreError> {
        let conn = self.lock();
        let detail = read_workspace(&conn, id, None)?;
        let state = read_workspace_state(&conn, id)?;
        let mut export = WorkspaceExport::new(detail.info.name, detail.snapshot, state);
        export.forget_absent_nodes();
        Ok(export)
    }

    pub fn import_workspace(
        &self,
        export: &WorkspaceExport,
        notices: &[WorkspaceNoticeKind],
    ) -> Result<i64, StoreError> {
        self.import_workspace_with(export, notices, &LegacyLogins::default())
    }

    /// Imports `export`, first giving each login an old output carried its account.
    pub(crate) fn import_workspace_with(
        &self,
        export: &WorkspaceExport,
        notices: &[WorkspaceNoticeKind],
        logins: &LegacyLogins,
    ) -> Result<i64, StoreError> {
        let mut document = export.clone();
        document.snapshot.graph.settle_arrays();
        document.validate_against(&sdrmm_decoder::descriptors())?;
        document.forget_absent_nodes();
        let now = now_rfc3339();
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let cleared = logins.settle(&tx, &mut document.snapshot)?;
        let json = serde_json::to_string(&document.snapshot)?;
        let name = free_workspace_name(&tx, document.name.trim())?;
        tx.execute(
            "INSERT INTO workspaces (name, created_at, updated_at, revision, nodes, snapshot) \
             VALUES (?1, ?2, ?2, 1, ?3, ?4)",
            params![name, now, document.snapshot.graph.nodes.len() as i64, json],
        )
        .map_err(|err| name_taken(err, &name))?;
        let id = tx.last_insert_rowid();
        write_workspace_state(&tx, id, &document.state)?;
        coherent_break::insert_notices(&tx, id, notices)?;
        if !cleared.is_empty() {
            let notice = WorkspaceNoticeKind::ClearedAccounts { nodes: cleared };
            coherent_break::insert_notices(&tx, id, &[notice])?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn update_workspace(
        &self,
        id: i64,
        req: &UpdateWorkspaceRequest,
        author: Option<&str>,
    ) -> Result<WorkspaceDetail, StoreError> {
        let ours = req
            .snapshot
            .clone()
            .map(|snapshot| Ours::prepare(settled(snapshot), req.revision))
            .transpose()?;
        if let Some(name) = &req.name {
            validate_name(name)?;
        }
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let row = read_row(&tx, id)?;
        if let Some(name) = &req.name {
            tx.execute(
                "UPDATE workspaces SET name = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, name, now_rfc3339()],
            )
            .map_err(|err| name_taken(err, name))?;
        }
        let snapshot = match ours {
            Some(ours) => ours.write(&tx, id, &row, author)?,
            None => row.snapshot(&tx, id)?,
        };
        let detail = workspace_detail(&tx, id, author, snapshot)?;
        tx.commit()?;
        Ok(detail)
    }

    pub fn undo_workspace(
        &self,
        id: i64,
        author: Option<&str>,
    ) -> Result<SteppedWorkspace, StoreError> {
        self.step_history(id, author, Step::Undo)
    }

    pub fn redo_workspace(
        &self,
        id: i64,
        author: Option<&str>,
    ) -> Result<SteppedWorkspace, StoreError> {
        self.step_history(id, author, Step::Redo)
    }

    /// Writes down a settings change so undo can reach it, next to the arrangement it belongs to.
    ///
    /// Answers whether the step is a new one: a burst of patches from one drag coalesces into the
    /// entry it started, and a patch that changed nothing records nothing.
    pub fn record_settings(
        &self,
        id: i64,
        step: &SettingsStep<'_>,
        author: Option<&str>,
    ) -> Result<bool, StoreError> {
        let before = serde_json::to_string(step.before)?;
        let after = serde_json::to_string(step.after)?;
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let row = read_row(&tx, id)?;
        let recorded = history::record(
            &tx,
            id,
            row.marked(),
            Some(RecordedSettings {
                node: step.node,
                before: &before,
                after: &after,
            }),
            author,
            row.revision,
        )?;
        tx.commit()?;
        Ok(recorded)
    }

    fn step_history(
        &self,
        id: i64,
        author: Option<&str>,
        step: Step,
    ) -> Result<SteppedWorkspace, StoreError> {
        let end = StoreError::WorkspaceHistoryEnd {
            id,
            step: step.name(),
        };
        let Some(author) = author else {
            return Err(end);
        };
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let row = read_row(&tx, id)?;
        let held = row.snapshot(&tx, id)?;
        let saved = read_workspace_state(&tx, id)?;
        let mut reached = history::reach(&tx, id, author, step, &held, &saved)?.ok_or(end)?;
        let revision = row.revision.saturating_add(1);
        if let Some(settings) = &mut reached.settings {
            *settings = settle_workspace_state(&tx, id, settings)?;
        }
        let upgraded = Upgraded::of(&reached.snapshot)?;
        upgraded.write(&tx, id, revision)?;
        history::record_step(&tx, id, author, step, &reached, upgraded.marked(), revision)?;
        let detail = workspace_detail(&tx, id, Some(author), upgraded.snapshot)?;
        tx.commit()?;
        Ok(SteppedWorkspace {
            detail,
            settings: reached.settings,
        })
    }

    pub fn history_nodes(&self, workspace_id: i64) -> Result<HashSet<String>, StoreError> {
        #[derive(serde::Deserialize)]
        struct Ids {
            graph: Graph,
        }
        #[derive(serde::Deserialize)]
        struct Graph {
            nodes: Vec<Node>,
        }
        #[derive(serde::Deserialize)]
        struct Node {
            id: String,
        }

        let conn = self.lock();
        let mut stmt =
            conn.prepare("SELECT snapshot FROM workspace_history WHERE workspace_id = ?1")?;
        let rows = stmt.query_map(params![workspace_id], |row| row.get::<_, String>(0))?;
        let mut nodes = HashSet::new();
        for json in rows {
            if let Ok(ids) = serde_json::from_str::<Ids>(&json?) {
                nodes.extend(ids.graph.nodes.into_iter().map(|node| node.id));
            }
        }
        Ok(nodes)
    }

    pub fn delete_workspace(&self, id: i64) -> Result<Option<i64>, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let deleted = tx.execute("DELETE FROM workspaces WHERE id = ?1", params![id])?;
        if deleted == 0 {
            return Err(StoreError::WorkspaceNotFound(id));
        }
        if active_workspace(&tx)? == Some(id) {
            let next: Option<i64> = tx
                .query_row("SELECT id FROM workspaces ORDER BY id LIMIT 1", [], |row| {
                    row.get(0)
                })
                .optional()?;
            set_active_workspace(&tx, next)?;
        }
        tx.execute(
            "DELETE FROM workspace_state WHERE workspace_id = ?1",
            params![id],
        )?;
        tx.execute(
            "DELETE FROM workspace_history WHERE workspace_id = ?1",
            params![id],
        )?;
        tx.execute(
            "DELETE FROM workspace_notices WHERE workspace_id = ?1",
            params![id],
        )?;
        tx.execute("DELETE FROM decoder_log WHERE workspace = ?1", params![id])?;
        secrets::collect(&tx)?;
        let active = active_workspace(&tx)?;
        tx.commit()?;
        Ok(active)
    }

    pub fn workspace_state(&self, workspace_id: i64) -> Result<WorkspaceState, StoreError> {
        let conn = self.lock();
        read_workspace_state(&conn, workspace_id)
    }

    pub fn put_workspace_state(
        &self,
        workspace_id: i64,
        state: &WorkspaceState,
    ) -> Result<(), StoreError> {
        let conn = self.lock();
        write_workspace_state(&conn, workspace_id, state)
    }

    pub fn activate_workspace(&self, id: i64) -> Result<(), StoreError> {
        let conn = self.lock();
        let exists: Option<i64> = conn
            .query_row(
                "SELECT id FROM workspaces WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(StoreError::WorkspaceNotFound(id));
        }
        set_active_workspace(&conn, Some(id))
    }

    pub fn active_workspace_id(&self) -> Result<Option<i64>, StoreError> {
        let conn = self.lock();
        active_workspace(&conn)
    }

    pub fn active_workspace(&self) -> Result<Option<WorkspaceDetail>, StoreError> {
        let conn = self.lock();
        match active_workspace(&conn)? {
            Some(id) => Ok(Some(read_workspace(&conn, id, None)?)),
            None => Ok(None),
        }
    }

    fn seed_workspaces(&self) -> Result<(), StoreError> {
        {
            let conn = self.lock();
            let existing: i64 =
                conn.query_row("SELECT COUNT(*) FROM workspaces", [], |row| row.get(0))?;
            if existing > 0 {
                return Ok(());
            }
        }
        let id = self.create_workspace("Workspace", &WorkspaceSnapshot::starter())?;
        self.activate_workspace(id)
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_log(&self) -> MutexGuard<'_, Connection> {
        self.log_reader
            .as_ref()
            .unwrap_or(&self.conn)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Reads the decoder log in one transaction, so every query of `read` sees the same rows.
    fn read_log<T>(
        &self,
        read: impl FnOnce(&Connection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let mut conn = self.lock_log();
        let tx = conn.transaction()?;
        read(&tx)
    }

    #[cfg(test)]
    pub(crate) fn hold(&self) -> MutexGuard<'_, Connection> {
        self.lock()
    }
}

fn validate_name(name: &str) -> Result<(), StoreError> {
    if name.trim().is_empty() || name.chars().count() > sdrmm_wire::workspace::MAX_NAME_LEN {
        return Err(StoreError::WorkspaceLayout(WorkspaceError::Name));
    }
    Ok(())
}

fn free_workspace_name(conn: &Connection, wanted: &str) -> Result<String, StoreError> {
    validate_name(wanted)?;
    let taken = |name: &str| -> Result<bool, StoreError> {
        Ok(conn
            .query_row(
                "SELECT 1 FROM workspaces WHERE name = ?1",
                params![name],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .is_some())
    };
    if !taken(wanted)? {
        return Ok(wanted.to_owned());
    }
    for copy in 2..=IMPORT_COPY_LIMIT {
        let suffix = format!(" ({copy})");
        let room = sdrmm_wire::MAX_NAME_LEN.saturating_sub(suffix.chars().count());
        let stem: String = wanted.chars().take(room).collect();
        let candidate = format!("{}{suffix}", stem.trim_end());
        if !taken(&candidate)? {
            return Ok(candidate);
        }
    }
    Err(StoreError::WorkspaceNameTaken(wanted.to_owned()))
}

fn active_workspace(conn: &Connection) -> Result<Option<i64>, StoreError> {
    Ok(conn.query_row(
        "SELECT workspace_id FROM active_workspace WHERE id = 0",
        [],
        |row| row.get(0),
    )?)
}

fn set_active_workspace(conn: &Connection, id: Option<i64>) -> Result<(), StoreError> {
    conn.execute(
        "UPDATE active_workspace SET workspace_id = ?1 WHERE id = 0",
        params![id],
    )?;
    Ok(())
}

fn read_workspace_info(conn: &Connection, id: i64) -> Result<WorkspaceInfo, StoreError> {
    conn.query_row(
        "SELECT id, name, created_at, updated_at, revision, nodes FROM workspaces WHERE id = ?1",
        params![id],
        |row| {
            Ok(WorkspaceInfo {
                id: row.get(0)?,
                name: row.get(1)?,
                created_at: row.get(2)?,
                updated_at: row.get(3)?,
                revision: row.get::<_, i64>(4)?.unsigned_abs(),
                nodes: row.get(5)?,
            })
        },
    )
    .optional()?
    .ok_or(StoreError::WorkspaceNotFound(id))
}

fn upsert_recording_row(conn: &Connection, row: &RecordingRow) -> Result<(), StoreError> {
    conn.prepare_cached(
        "INSERT INTO recordings (stem, name, created_at, device_label, center_hz, \
         sample_rate, samples, bytes, tags, note, lanes) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
         ON CONFLICT(stem) DO UPDATE SET name = excluded.name, \
         created_at = excluded.created_at, \
         device_label = excluded.device_label, center_hz = excluded.center_hz, \
         sample_rate = excluded.sample_rate, samples = excluded.samples, \
         bytes = excluded.bytes, tags = excluded.tags, note = excluded.note, \
         lanes = excluded.lanes \
         WHERE recordings.name IS NOT excluded.name \
         OR recordings.created_at IS NOT excluded.created_at \
         OR recordings.device_label IS NOT excluded.device_label \
         OR recordings.center_hz IS NOT excluded.center_hz \
         OR recordings.sample_rate IS NOT excluded.sample_rate \
         OR recordings.samples IS NOT excluded.samples \
         OR recordings.bytes IS NOT excluded.bytes \
         OR recordings.tags IS NOT excluded.tags \
         OR recordings.note IS NOT excluded.note \
         OR recordings.lanes IS NOT excluded.lanes",
    )?
    .execute(params![
        row.stem,
        row.name,
        row.created_at,
        row.device_label,
        row.center_hz,
        row.sample_rate,
        row.samples as i64,
        row.bytes as i64,
        serde_json::to_string(&row.tags)?,
        row.note,
        row.lanes
    ])?;
    Ok(())
}

fn prune_recording_rows(conn: &Connection, keep_stems: &[&str]) -> Result<(), StoreError> {
    conn.execute(
        "DELETE FROM recordings WHERE stem NOT IN (SELECT value FROM json_each(?1))",
        params![serde_json::to_string(keep_stems)?],
    )?;
    Ok(())
}

fn read_workspace(
    conn: &Connection,
    id: i64,
    author: Option<&str>,
) -> Result<WorkspaceDetail, StoreError> {
    let snapshot = read_row(conn, id)?.snapshot(conn, id)?;
    workspace_detail(conn, id, author, snapshot)
}

/// The detail of workspace `id` around a `snapshot` already parsed from its stored row.
fn workspace_detail(
    conn: &Connection,
    id: i64,
    author: Option<&str>,
    snapshot: WorkspaceSnapshot,
) -> Result<WorkspaceDetail, StoreError> {
    Ok(WorkspaceDetail {
        info: read_workspace_info(conn, id)?,
        snapshot,
        history: history::read(conn, id, author)?,
        state: read_workspace_state(conn, id)?,
        notices: coherent_break::read_notices(conn, id)?,
    })
}

fn forget_released_radios(
    conn: &Connection,
    id: i64,
    held: &PatchGraph,
    graph: &PatchGraph,
) -> Result<(), StoreError> {
    let released = graph.released_radios(held);
    if released.is_empty() {
        return Ok(());
    }
    let mut state = read_workspace_state(conn, id)?;
    for node in &released {
        state.forget_device(node);
    }
    write_workspace_state(conn, id, &state)
}

/// A client's snapshot on its way in: checked, and passed through the steps before the store
/// is locked, so a write made against the revision it holds runs them only there.
struct Ours {
    snapshot: WorkspaceSnapshot,
    sent: u64,
    upgraded: Upgraded,
    /// It holds a channel or processor that is not loaded, which only the stored row can allow.
    unloaded: bool,
}

/// Whether `snapshot` holds a channel or processor that is not loaded, refusing any other fault.
fn holds_unloaded(snapshot: &WorkspaceSnapshot) -> Result<bool, StoreError> {
    match snapshot.validate_against(&sdrmm_decoder::descriptors()) {
        Ok(()) => Ok(snapshot
            .graph
            .nodes
            .iter()
            .any(|node| node.body.awaits_processor())),
        Err(WorkspaceError::Patch(PatchError::ChannelType(_))) => Ok(true),
        Err(error) => Err(error.into()),
    }
}

impl Ours {
    fn prepare(snapshot: WorkspaceSnapshot, sent: u64) -> Result<Self, StoreError> {
        let unloaded = holds_unloaded(&snapshot)?;
        let upgraded = Upgraded::of(&snapshot)?;
        Ok(Self {
            snapshot,
            sent,
            upgraded,
            unloaded,
        })
    }

    /// Writes this over `row`, merged first when it was made against an older revision, and
    /// answers the snapshot a read now gives.
    fn write(
        self,
        conn: &Connection,
        id: i64,
        row: &StoredRow,
        author: Option<&str>,
    ) -> Result<WorkspaceSnapshot, StoreError> {
        let held = row.snapshot(conn, id)?;
        let (merged, upgraded) = if self.sent == row.revision {
            if self.unloaded {
                self.snapshot
                    .validate_beside(&sdrmm_decoder::descriptors(), &[&held.graph])?;
            }
            (self.snapshot, self.upgraded)
        } else {
            let merged = rebase(conn, id, self.sent, row.revision, &held, &self.snapshot)?;
            let upgraded = Upgraded::of(&merged)?;
            (merged, upgraded)
        };
        if merged == held {
            return Ok(held);
        }
        let revision = row.revision.saturating_add(1);
        forget_released_radios(conn, id, &held.graph, &merged.graph)?;
        history::record(conn, id, upgraded.marked(), None, author, revision)?;
        upgraded.write(conn, id, revision)?;
        Ok(upgraded.snapshot)
    }
}

fn rebase(
    conn: &Connection,
    id: i64,
    sent: u64,
    current: u64,
    held: &WorkspaceSnapshot,
    ours: &WorkspaceSnapshot,
) -> Result<WorkspaceSnapshot, StoreError> {
    let conflict = || StoreError::WorkspaceConflict { id, sent, current };
    let base = history::snapshot_at(conn, id, sent)?.ok_or_else(conflict)?;
    let descriptors = sdrmm_decoder::descriptors();
    ours.validate_beside(&descriptors, &[&base.graph])?;
    let mut merged = crate::merge::merge_typed(&base, ours, held).map_err(|_| conflict())?;
    merged.drop_dangling();
    merged
        .validate_beside(&descriptors, &[&held.graph])
        .map_err(|_| conflict())?;
    Ok(merged)
}

#[cfg(test)]
fn parse_workspace_snapshot(json: &str) -> Result<WorkspaceSnapshot, serde_json::Error> {
    let mut value: serde_json::Value = serde_json::from_str(json)?;
    steps::upgrade(&mut value);
    typed_snapshot(&value)
}

/// A snapshot the steps already passed, read as this build's type.
fn typed_snapshot(value: &serde_json::Value) -> Result<WorkspaceSnapshot, serde_json::Error> {
    current_snapshot(&value.to_string())
}

/// A stored text the steps leave as it is, read as this build's type.
fn current_snapshot(json: &str) -> Result<WorkspaceSnapshot, serde_json::Error> {
    current_version(serde_json::from_str(json)?)
}

fn current_version(snapshot: WorkspaceSnapshot) -> Result<WorkspaceSnapshot, serde_json::Error> {
    if snapshot.version != WORKSPACE_SNAPSHOT_VERSION {
        return Err(serde::de::Error::custom(WorkspaceError::Version(
            snapshot.version,
        )));
    }
    Ok(snapshot)
}

fn drop_retired_channels(snapshot: &mut serde_json::Value) {
    let retired: HashSet<String> = snapshot
        .get("graph")
        .and_then(|graph| graph.get("nodes"))
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|node| node_kind(node) == Some(NodeKind::Channel.as_str()))
        .filter(|node| {
            node.get("data")
                .and_then(|data| data.get("channel_type"))
                .and_then(serde_json::Value::as_str)
                .is_some_and(sdrmm_wire::retired_channel_type)
        })
        .filter_map(|node| node.get("id")?.as_str().map(str::to_owned))
        .collect();
    remove_nodes(snapshot, &retired);
}

fn remove_nodes(snapshot: &mut serde_json::Value, retired: &HashSet<String>) {
    if retired.is_empty() {
        return;
    }
    let named = |value: &serde_json::Value, key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|id| retired.contains(id))
    };
    let touches = |edge: &serde_json::Value| {
        ["from", "to"]
            .iter()
            .any(|end| edge.get(end).is_some_and(|end| named(end, "node")))
    };
    if let Some(graph) = snapshot.get_mut("graph") {
        if let Some(nodes) = graph
            .get_mut("nodes")
            .and_then(serde_json::Value::as_array_mut)
        {
            nodes.retain(|node| !named(node, "id"));
        }
        if let Some(edges) = graph
            .get_mut("edges")
            .and_then(serde_json::Value::as_array_mut)
        {
            edges.retain(|edge| !touches(edge));
        }
    }
    if let Some(slots) = snapshot
        .get_mut("rack")
        .and_then(|rack| rack.get_mut("slots"))
        .and_then(serde_json::Value::as_array_mut)
    {
        slots.retain(|slot| !named(slot, "node"));
    }
}

/// A scope wired only to a channel's baseband drew that baseband, so it retires as a baseband
/// scope. A scope also fed IQ stays a scope and its baseband wire is refused.
fn migrate_baseband_scopes(snapshot: &mut serde_json::Value) {
    let Some(graph) = snapshot.get_mut("graph") else {
        return;
    };
    let (mut tapped, mut fed) = (HashSet::new(), HashSet::new());
    for edge in graph
        .get("edges")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        match edge_end(edge, "to") {
            Some((sink, "baseband")) => tapped.insert(sink.to_owned()),
            Some((sink, "iq")) => fed.insert(sink.to_owned()),
            _ => false,
        };
    }
    for node in graph
        .get_mut("nodes")
        .and_then(serde_json::Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        let drew_baseband = node
            .get("id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|id| tapped.contains(id) && !fed.contains(id));
        if drew_baseband && node_kind(node) == Some(NodeKind::Scope.as_str()) {
            node["kind"] = serde_json::json!(steps::RETIRED_BASEBAND_SCOPE);
        }
    }
}

fn settled(mut snapshot: WorkspaceSnapshot) -> WorkspaceSnapshot {
    snapshot.graph.settle_arrays();
    snapshot
}

fn migrate_dataless_nodes(snapshot: &mut serde_json::Value) {
    for node in snapshot
        .get_mut("graph")
        .and_then(|graph| graph.get_mut("nodes"))
        .and_then(serde_json::Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        let gained_data = node_kind(node)
            .and_then(NodeKind::parse)
            .is_some_and(|kind| {
                matches!(
                    kind,
                    NodeKind::Recorder
                        | NodeKind::AudioRecorder
                        | NodeKind::Scanner
                        | NodeKind::DecoderLog
                )
            });
        if gained_data && node.get("data").is_none() {
            node["data"] = serde_json::json!({});
        }
    }
}

fn migrate_signal_finders(snapshot: &mut serde_json::Value) {
    let Some(nodes) = snapshot
        .get_mut("graph")
        .and_then(|graph| graph.get_mut("nodes"))
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    for node in nodes {
        if node_kind(node) != Some(LEGACY_SIGNAL_FINDER) {
            continue;
        }
        node["kind"] = serde_json::json!(NodeKind::SpectrumMonitor.as_str());
        let Some(data) = node
            .get_mut("data")
            .and_then(serde_json::Value::as_object_mut)
        else {
            continue;
        };
        data.remove("dwell_ms");
        if let Some(record) = data.remove("record") {
            data.entry("record_audio").or_insert(record);
        }
    }
}

fn migrate_device_locks(snapshot: &mut serde_json::Value) {
    let Some(nodes) = snapshot
        .get_mut("graph")
        .and_then(|graph| graph.get_mut("nodes"))
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    for node in nodes {
        if node_kind(node) != Some(NodeKind::Device.as_str()) {
            continue;
        }
        let Some(data) = node
            .get_mut("data")
            .and_then(serde_json::Value::as_object_mut)
        else {
            continue;
        };
        let Some(locked) = data.remove("tuning_locked") else {
            continue;
        };
        if locked.as_bool() == Some(true) && !data.contains_key("locked_streams") {
            data.insert("locked_streams".to_owned(), serde_json::json!([0]));
        }
    }
}

fn node_kind(node: &serde_json::Value) -> Option<&str> {
    node.get("kind").and_then(serde_json::Value::as_str)
}

fn migrate_legacy(value: &mut serde_json::Value) {
    drop_retired_channels(value);
    migrate_call_buffers(value);
    migrate_trunk_carriers(value);
    migrate_event_outputs(value);
    migrate_recording_devices(value);
    migrate_control_wires(value);
    migrate_device_locks(value);
    migrate_signal_finders(value);
    migrate_baseband_scopes(value);
    migrate_dataless_nodes(value);
}

fn edge_end<'a>(edge: &'a serde_json::Value, end: &str) -> Option<(&'a str, &'a str)> {
    let end = edge.get(end)?;
    Some((end.get("node")?.as_str()?, end.get("port")?.as_str()?))
}

/// A scanner or hunt used to drive a radio through its control port. It drives a decoder now,
/// and the radio follows that decoder, so a wire into a radio moves onto the one decoder the
/// radio feeds. A radio feeding several decoders, or none, leaves the tool unwired.
fn migrate_control_wires(snapshot: &mut serde_json::Value) {
    let Some(graph) = snapshot.get_mut("graph") else {
        return;
    };
    let nodes = graph
        .get("nodes")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten();
    let mut radios: HashSet<String> = HashSet::new();
    let mut decoders: HashSet<String> = HashSet::new();
    let mut sweepers: HashSet<String> = HashSet::new();
    for node in nodes {
        let Some(id) = node.get("id").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let kind = node_kind(node);
        if kind == Some(NodeKind::Device.as_str()) {
            radios.insert(id.to_owned());
        } else if kind == Some(NodeKind::Channel.as_str()) {
            decoders.insert(id.to_owned());
        } else if kind == Some(NodeKind::Scanner.as_str()) || kind == Some(NodeKind::Hunt.as_str())
        {
            sweepers.insert(id.to_owned());
        }
    }
    if radios.is_empty() || sweepers.is_empty() {
        return;
    }
    let Some(edges) = graph
        .get_mut("edges")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    let mut fed: HashMap<String, Vec<String>> = HashMap::new();
    for edge in edges.iter() {
        let (Some((source, out)), Some((sink, input))) =
            (edge_end(edge, "from"), edge_end(edge, "to"))
        else {
            continue;
        };
        if radios.contains(source)
            && out.starts_with("iq")
            && input == "iq"
            && decoders.contains(sink)
        {
            fed.entry(source.to_owned())
                .or_default()
                .push(sink.to_owned());
        }
    }
    let mut taken: HashSet<String> = HashSet::new();
    let mut moved = Vec::with_capacity(edges.len());
    for edge in edges.drain(..) {
        let (Some((source, _)), Some((sink, port))) =
            (edge_end(&edge, "from"), edge_end(&edge, "to"))
        else {
            moved.push(edge);
            continue;
        };
        let sink = sink.to_owned();
        if port != "control" || !radios.contains(&sink) || !sweepers.contains(source) {
            moved.push(edge);
            continue;
        }
        let Some(decoder) = fed
            .get(&sink)
            .filter(|found| found.len() == 1)
            .map(|found| &found[0])
        else {
            continue;
        };
        if !taken.insert(decoder.clone()) {
            continue;
        }
        let mut edge = edge;
        edge["to"] = serde_json::json!({ "node": decoder, "port": "control" });
        moved.push(edge);
    }
    *edges = moved;
}

fn migrate_recording_devices(snapshot: &mut serde_json::Value) {
    let Some(nodes) = snapshot
        .get_mut("graph")
        .and_then(|graph| graph.get_mut("nodes"))
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    for node in nodes {
        if node_kind(node) != Some(NodeKind::Device.as_str()) {
            continue;
        }
        let Some(device) = node.get("data").and_then(|data| data.get("device")) else {
            continue;
        };
        if device.get("backend").and_then(serde_json::Value::as_str) != Some("virtual") {
            continue;
        }
        let Some(stem) = device
            .get("key")
            .and_then(serde_json::Value::as_str)
            .and_then(|key| key.strip_prefix("file:"))
            .and_then(legacy_recording_stem)
        else {
            continue;
        };
        node["data"] = serde_json::json!({
            "device": { "backend": DeviceBackend::RECORDING.as_str(), "key": stem }
        });
    }
}

fn migrated_recording_device_id(device_id: &str) -> Option<String> {
    let stem = legacy_recording_stem(device_id.strip_prefix("virtual:file:")?)?;
    Some(format!("{}:{stem}", DeviceBackend::RECORDING))
}

fn legacy_recording_stem(path: &str) -> Option<String> {
    let stem = path.rsplit(['/', '\\']).next()?;
    sdrmm_wire::recording_stem_valid(stem).then(|| stem.to_owned())
}

/// Discord and Matrix used to be the only sinks a decoder could feed. Discord is one shape of
/// webhook now, so the node it lived on carries any HTTPS endpoint or an MQTT broker instead.
fn migrate_event_outputs(snapshot: &mut serde_json::Value) {
    let Some(nodes) = snapshot
        .get_mut("graph")
        .and_then(|graph| graph.get_mut("nodes"))
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    for node in nodes {
        if node_kind(node) != Some(LEGACY_CHAT_OUTPUT) {
            continue;
        }
        node["kind"] = serde_json::json!(NodeKind::EventOutput.as_str());
        let Some(target) = node.get_mut("data").and_then(|data| data.get_mut("target")) else {
            continue;
        };
        if target.get("service").and_then(serde_json::Value::as_str) != Some("discord") {
            continue;
        }
        let url = target
            .get("webhook_url")
            .cloned()
            .unwrap_or_else(|| serde_json::Value::String(String::new()));
        *target = serde_json::json!({ "service": "webhook", "url": url, "format": "discord" });
    }
}

/// A trunk system used to be fed by DMR decoders wired into it. It runs its own decoders now, so
/// the wires that fed it name a port that no longer exists and would refuse the whole patch.
fn migrate_trunk_carriers(snapshot: &mut serde_json::Value) {
    let Some(graph) = snapshot.get_mut("graph") else {
        return;
    };
    let systems: HashSet<String> = graph
        .get("nodes")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|node| node_kind(node) == Some(NodeKind::Trunk.as_str()))
        .filter_map(|node| node.get("id")?.as_str().map(str::to_owned))
        .collect();
    if systems.is_empty() {
        return;
    }
    let Some(edges) = graph
        .get_mut("edges")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    edges.retain(|edge| {
        let Some(end) = edge.get("to") else {
            return true;
        };
        let lands = end
            .get("node")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|id| systems.contains(id));
        let port = end.get("port").and_then(serde_json::Value::as_str);
        !(lands && matches!(port, Some("events" | "carriers")))
    });
}

fn migrate_call_buffers(snapshot: &mut serde_json::Value) {
    let Some(graph) = snapshot.get_mut("graph") else {
        return;
    };
    let legacy_ids: HashSet<String> = graph
        .get("nodes")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|node| node_kind(node) == Some(LEGACY_CALL_BUFFER))
        .filter_map(|node| node.get("id")?.as_str().map(str::to_owned))
        .collect();
    if legacy_ids.is_empty() {
        return;
    }
    let systems: HashSet<String> = graph
        .get("nodes")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|node| node_kind(node) == Some(NodeKind::Trunk.as_str()))
        .filter_map(|node| node.get("id")?.as_str().map(str::to_owned))
        .collect();
    if let Some(nodes) = graph
        .get_mut("nodes")
        .and_then(serde_json::Value::as_array_mut)
    {
        nodes.retain(|node| {
            node.get("id")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|id| !legacy_ids.contains(id))
        });
    }
    if let Some(edges) = graph
        .get_mut("edges")
        .and_then(serde_json::Value::as_array_mut)
    {
        edges.retain(|edge| {
            let source = edge
                .get("from")
                .and_then(|end| end.get("node"))
                .and_then(serde_json::Value::as_str);
            let target = edge
                .get("to")
                .and_then(|end| end.get("node"))
                .and_then(serde_json::Value::as_str);
            let legacy = |end: Option<&str>| end.is_some_and(|id| legacy_ids.contains(id));
            let trunk_audio = source.is_some_and(|id| systems.contains(id))
                && edge
                    .get("from")
                    .and_then(|end| end.get("port"))
                    .and_then(serde_json::Value::as_str)
                    == Some("trunk_audio");
            !(legacy(source) || legacy(target) || trunk_audio)
        });
        for edge in edges {
            let target_is_system = edge
                .get("to")
                .and_then(|end| end.get("node"))
                .and_then(serde_json::Value::as_str)
                .is_some_and(|id| systems.contains(id));
            let source_is_system = edge
                .get("from")
                .and_then(|end| end.get("node"))
                .and_then(serde_json::Value::as_str)
                .is_some_and(|id| systems.contains(id));
            if target_is_system
                && let Some(port) = edge.get_mut("to").and_then(|end| end.get_mut("port"))
                && port.as_str() == Some("carriers")
            {
                *port = serde_json::Value::String("events".to_owned());
            }
            if source_is_system
                && let Some(port) = edge.get_mut("from").and_then(|end| end.get_mut("port"))
                && port.as_str() == Some("trunk_events")
            {
                *port = serde_json::Value::String("events".to_owned());
            }
        }
    }
}

fn name_taken(err: rusqlite::Error, name: &str) -> StoreError {
    match err.sqlite_error_code() {
        Some(rusqlite::ErrorCode::ConstraintViolation) => {
            StoreError::WorkspaceNameTaken(name.to_string())
        }
        _ => StoreError::Db(err),
    }
}

/// Seconds within which the same line from the same node folds into the row above instead of
/// starting one of its own, so a site that announces itself twice a second keeps the log readable.
const LOG_REPEAT_WINDOW_S: f64 = 300.0;

struct DecoderLogRow {
    origin: Option<String>,
    id: i64,
    at: String,
    device_set: u32,
    channel: u32,
    node: Option<String>,
    kind: String,
    freq_hz: f64,
    station: Option<String>,
    summary: String,
    event: String,
    repeats: u32,
}

/// The Decoder log nodes of the active workspace.
fn decoder_logs(conn: &Connection) -> Result<Vec<String>, StoreError> {
    let Some(id) = active_workspace(conn)? else {
        return Ok(Vec::new());
    };
    let graph = read_row(conn, id)?.snapshot(conn, id)?.graph;
    Ok(graph
        .nodes
        .into_iter()
        .filter(|node| matches!(node.body, sdrmm_wire::NodeBody::DecoderLog(_)))
        .map(|node| node.id)
        .collect())
}

const LOG_COLUMNS: &str = "decoder_log.id, decoder_log.at, decoder_log.device_set, \
     decoder_log.channel, decoder_log.node, decoder_log.kind, decoder_log.freq_hz, \
     decoder_log.station, decoder_log.summary, decoder_log.event, decoder_log.origin, \
     decoder_log.repeats";

fn select_decoder_log(
    conn: &Connection,
    predicate: &DecoderLogPredicate,
    limit: u32,
) -> Result<Vec<DecoderLogEntry>, StoreError> {
    let sql = format!(
        "SELECT {LOG_COLUMNS} FROM {}{} ORDER BY {} LIMIT ?",
        predicate.from, predicate.clause, predicate.order
    );
    let mut params = predicate.params.clone();
    params.push(Value::Integer(i64::from(limit)));
    read_log_entries(conn, &sql, params)
}

fn read_log_entries(
    conn: &Connection,
    sql: &str,
    params: Vec<Value>,
) -> Result<Vec<DecoderLogEntry>, StoreError> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params_from_iter(params), |row| {
        Ok(DecoderLogRow {
            id: row.get(0)?,
            at: row.get(1)?,
            device_set: row.get(2)?,
            channel: row.get(3)?,
            node: row.get(4)?,
            kind: row.get(5)?,
            freq_hz: row.get(6)?,
            station: row.get(7)?,
            summary: row.get(8)?,
            event: row.get(9)?,
            origin: row.get(10)?,
            repeats: row.get(11)?,
        })
    })?;
    let mut entries = Vec::new();
    for row in rows {
        let row = row?;
        entries.push(DecoderLogEntry {
            origin: row
                .origin
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?,
            id: row.id,
            at: row.at,
            device_set: row.device_set,
            channel: row.channel,
            node: row.node,
            kind: row.kind,
            freq_hz: row.freq_hz,
            station: row.station,
            summary: row.summary,
            repeats: row.repeats,
            event: serde_json::from_str(&row.event)?,
            view: None,
            callsign: None,
        });
    }
    Ok(entries)
}

const LOG_FROM: &str = "decoder_log";

const LOG_FROM_SINK: &str = "decoder_log_sinks AS s JOIN decoder_log ON decoder_log.id = s.entry";

const LOG_ORDER: &str = "decoder_log.at DESC, decoder_log.id DESC";

const LOG_ORDER_SINK: &str = "s.at DESC, s.entry DESC";

struct DecoderLogPredicate {
    from: &'static str,
    order: &'static str,
    clause: String,
    params: Vec<Value>,
}

impl DecoderLogPredicate {
    fn build(
        filter: &DecoderLogQuery,
        workspace: Option<i64>,
        run_start: &str,
        named: &[String],
    ) -> Result<Self, StoreError> {
        let sources_term: String;
        let search_term: String;
        let mut terms: Vec<&str> = Vec::new();
        let mut params = Vec::new();
        let kinds_term: String;
        let (from, order) = match &filter.sink {
            Some(sink) => {
                if sink.is_empty() || sink.len() > sdrmm_wire::patch::MAX_NODE_ID_LEN {
                    return Err(StoreError::Sources(sink.clone()));
                }
                terms.push("s.sink = ?");
                params.push(Value::Text(sink.clone()));
                terms.push("decoder_log.workspace IS ?");
                params.push(workspace.map_or(Value::Null, Value::Integer));
                (LOG_FROM_SINK, LOG_ORDER_SINK)
            }
            None => (LOG_FROM, LOG_ORDER),
        };
        if let Some(kind) = &filter.kind {
            terms.push("decoder_log.kind = ?");
            params.push(Value::Text(kind.clone()));
        }
        let kinds = filter
            .kind_list()
            .map_err(|bad| StoreError::Sources(bad.to_owned()))?;
        if !kinds.is_empty() {
            let holes = vec!["?"; kinds.len()].join(", ");
            kinds_term = format!("decoder_log.kind IN ({holes})");
            terms.push(&kinds_term);
            for kind in kinds {
                params.push(Value::Text(kind));
            }
        }
        if let Some(device_set) = filter.device_set {
            terms.push("decoder_log.device_set = ?");
            params.push(Value::Integer(i64::from(device_set)));
        }
        let scope = filter
            .scope()
            .map_err(|bad| StoreError::Sources(bad.to_owned()))?;
        if let Some(scope) = scope {
            sources_term = scope_clause(&scope, workspace, run_start, &mut params);
            terms.push(&sources_term);
        }
        if let Some(since) = &filter.since {
            terms.push("decoder_log.at >= ?");
            params.push(Value::Text(normalize_timestamp(since)?));
        }
        if let Some(until) = &filter.until {
            terms.push("decoder_log.at <= ?");
            params.push(Value::Text(normalize_timestamp(until)?));
        }
        if let Some(q) = &filter.q {
            search_term = search_clause(q, named, workspace, &mut params);
            terms.push(&search_term);
        }

        let clause = if terms.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", terms.join(" AND "))
        };
        Ok(Self {
            from,
            order,
            clause,
            params,
        })
    }
}

/// The search term: a row matches on its station, summary or transcript, and a row naming no
/// station also matches when the operator named the node that heard it after `q`.
fn search_clause(
    q: &str,
    named: &[String],
    workspace: Option<i64>,
    params: &mut Vec<Value>,
) -> String {
    let pattern = Value::Text(format!("%{}%", escape_like(q)));
    params.extend([pattern.clone(), pattern.clone(), pattern]);
    let text = "decoder_log.station LIKE ? ESCAPE '\\' OR decoder_log.summary LIKE ? ESCAPE '\\' \
                OR json_extract(decoder_log.event, '$.data.transcript') LIKE ? ESCAPE '\\'";
    let Some(workspace) = workspace.filter(|_| !named.is_empty()) else {
        return format!("({text})");
    };
    params.push(Value::Integer(workspace));
    params.extend(named.iter().cloned().map(Value::Text));
    let holes = vec!["?"; named.len()].join(", ");
    format!(
        "({text} OR (decoder_log.station IS NULL AND decoder_log.workspace = ? \
         AND decoder_log.node IN ({holes})))"
    )
}

fn scope_clause(
    scope: &LogScope,
    workspace: Option<i64>,
    run_start: &str,
    params: &mut Vec<Value>,
) -> String {
    let mut halves: Vec<String> = Vec::new();
    if !scope.nodes.is_empty()
        && let Some(workspace) = workspace
    {
        params.push(Value::Integer(workspace));
        for node in &scope.nodes {
            params.push(Value::Text(node.clone()));
        }
        let slots = vec!["?"; scope.nodes.len()].join(", ");
        halves.push(format!(
            "(decoder_log.workspace = ? AND decoder_log.node IN ({slots}))"
        ));
    }
    if !scope.channels.is_empty() {
        params.push(Value::Text(run_start.to_owned()));
        for (device_set, channel) in &scope.channels {
            params.push(Value::Integer(i64::from(*device_set)));
            params.push(Value::Integer(i64::from(*channel)));
        }
        let pairs =
            vec!["(decoder_log.device_set = ? AND decoder_log.channel = ?)"; scope.channels.len()];
        halves.push(format!(
            "(decoder_log.node IS NULL AND decoder_log.at >= ? AND ({}))",
            pairs.join(" OR ")
        ));
    }
    if halves.is_empty() {
        return "0".to_owned();
    }
    format!("({})", halves.join(" OR "))
}

fn escape_like(needle: &str) -> String {
    let mut out = String::with_capacity(needle.len());
    for ch in needle.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn normalize_timestamp(at: &str) -> Result<String, StoreError> {
    let ts: jiff::Timestamp = at
        .parse()
        .map_err(|_| StoreError::Timestamp(at.to_string()))?;
    Ok(rfc3339(ts))
}

pub(crate) fn rfc3339(ts: jiff::Timestamp) -> String {
    format!("{ts:.9}")
}

/// The connection while it writes the decoder log: its commits reach the disk with the next
/// checkpoint or full commit, not each on its own. A power cut can cost the last rows, never a
/// workspace or an account, which commit in full.
struct Relaxed<'c>(&'c Connection);

impl<'c> Relaxed<'c> {
    fn over(conn: &'c Connection) -> Result<Self, StoreError> {
        let relaxed = Self(conn);
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Ok(relaxed)
    }
}

impl std::ops::Deref for Relaxed<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.0
    }
}

impl Drop for Relaxed<'_> {
    fn drop(&mut self) {
        if let Err(error) = self.0.pragma_update(None, "synchronous", "FULL") {
            tracing::error!(%error, "store commits stay relaxed");
        }
    }
}

fn share_with_other_processes(conn: &Connection) -> Result<(), StoreError> {
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    Ok(())
}

/// A read-only connection to the database at `path`, if `conn` keeps the write-ahead log that
/// lets it read while `conn` writes.
fn open_log_reader(
    path: Option<&Path>,
    conn: &Connection,
) -> Result<Option<Mutex<Connection>>, StoreError> {
    let journal: String = conn.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
    let Some(path) = path.filter(|_| journal == "wal") else {
        return Ok(None);
    };
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let reader = Connection::open_with_flags(path, flags)?;
    reader.busy_timeout(BUSY_TIMEOUT)?;
    Ok(Some(Mutex::new(reader)))
}

/// How many migrations the database has run, refusing one a newer build wrote.
fn migrations_done(conn: &Connection) -> Result<usize, StoreError> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let done = usize::try_from(version).unwrap_or(0);
    if done > MIGRATIONS.len() {
        return Err(StoreError::NewerSchema {
            found: version,
            known: MIGRATIONS.len(),
        });
    }
    Ok(done)
}

fn migrate(conn: &Connection) -> Result<(), StoreError> {
    let done = migrations_done(conn)?;
    for (i, migration) in MIGRATIONS.iter().enumerate().skip(done) {
        conn.execute_batch(&format!(
            "BEGIN;\n{migration}\nPRAGMA user_version = {};\nCOMMIT;",
            i + 1
        ))?;
    }
    Ok(())
}

fn ensure_server_id(conn: &Connection) -> Result<String, rusqlite::Error> {
    conn.execute(
        "INSERT OR IGNORE INTO server_meta (key, value) VALUES (?1, lower(hex(randomblob(16))))",
        params![SERVER_ID_KEY],
    )?;
    conn.query_row(
        "SELECT value FROM server_meta WHERE key = ?1",
        params![SERVER_ID_KEY],
        |row| row.get(0),
    )
}

fn now_rfc3339() -> String {
    rfc3339(jiff::Timestamp::now())
}

#[must_use]
pub fn rfc3339_now() -> String {
    now_rfc3339()
}

mod accounts;
mod arrays;
mod atlas;
mod audio_fx_lift;
mod coherent_break;
mod cps;
mod cps_groups;
mod history;
mod legacy_logins;
mod log_groups;
mod nanovna;
mod phones;
mod private;
mod secrets;
mod seen_recordings;
mod sessions;
mod sky_readings;
mod steps;
mod upgraded;

pub(crate) use cps_groups::GroupRow;
pub(crate) use legacy_logins::LegacyLogins;
pub(crate) use phones::{OfferFailure, OfferRow, PairWrite, PhoneRow};
pub(crate) use sessions::SessionRow;
pub(crate) use sky_readings::SkyRow;
pub(crate) use steps::upgrade_import;

#[cfg(test)]
mod recording_sync_tests;
#[cfg(test)]
mod tests;
