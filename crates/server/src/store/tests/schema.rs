use super::*;

#[test]
fn migration_is_idempotent() {
    let conn = Connection::open_in_memory().expect("open");
    migrate(&conn).expect("first migrate");
    migrate(&conn).expect("second migrate");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, MIGRATIONS.len() as i64);
}

#[test]
fn a_file_database_waits_for_other_writers_and_keeps_a_write_ahead_log() {
    let file = tempfile::NamedTempFile::new().expect("temp db");
    let store = Store::open(Some(file.path())).expect("open");
    let number = |name: &str| -> i64 {
        store
            .hold()
            .query_row(&format!("PRAGMA {name}"), [], |row| row.get(0))
            .expect("pragma")
    };
    let journal: String = store
        .hold()
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("pragma");
    assert_eq!(journal, "wal");
    assert_eq!(
        number("busy_timeout"),
        i64::try_from(BUSY_TIMEOUT.as_millis()).expect("millis")
    );
    assert_eq!(number("foreign_keys"), 1);
    let second = Store::open(Some(file.path())).expect("a second process opens it too");
    second
        .create_preset("from elsewhere", &snapshot())
        .expect("a second connection writes");
}

#[test]
fn server_id_is_stable_across_opens() {
    let file = tempfile::NamedTempFile::new().expect("temp db");
    let first = Store::open(Some(file.path())).expect("first open");
    let id = first.server_id();
    drop(first);
    let again = Store::open(Some(file.path())).expect("second open");
    assert_eq!(again.server_id(), id);
    assert_eq!(id.len(), 32);
    assert!(
        id.chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    );
    let other = Store::open(None).expect("in memory");
    assert_ne!(other.server_id(), id);
}

#[test]
fn a_newer_schema_is_refused() {
    let conn = Connection::open_in_memory().expect("open");
    migrate(&conn).expect("migrate");
    let newer = MIGRATIONS.len() + 1;
    conn.execute_batch(&format!("PRAGMA user_version = {newer};"))
        .expect("bump");
    let err = migrate(&conn).expect_err("newer schema");
    assert!(matches!(
        err,
        StoreError::NewerSchema { found, known } if found == newer as i64 && known == MIGRATIONS.len()
    ));
}

#[test]
fn checking_the_schema_refuses_a_newer_one_and_upgrades_nothing() {
    let file = tempfile::NamedTempFile::new().expect("temp db");
    let version = |conn: &Connection| -> i64 {
        conn.query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("version")
    };
    Store::check_schema(file.path()).expect("an empty database");
    let conn = Connection::open(file.path()).expect("open");
    assert_eq!(version(&conn), 0);

    let newer = MIGRATIONS.len() + 1;
    conn.execute_batch(&format!("PRAGMA user_version = {newer};"))
        .expect("bump");
    assert!(matches!(
        Store::check_schema(file.path()),
        Err(StoreError::NewerSchema { .. })
    ));
}

#[test]
fn a_fresh_database_is_seeded_with_one_active_workspace() {
    let store = Store::open(None).expect("open");
    let listed = store.list_workspaces().expect("list");
    assert_eq!(listed.workspaces.len(), 1);
    assert_eq!(listed.workspaces[0].name, "Workspace");
    assert_eq!(listed.workspaces[0].revision, 1);
    assert_eq!(listed.workspaces[0].nodes, 3);
    assert_eq!(listed.active, Some(listed.workspaces[0].id));

    let active = store.active_workspace().expect("active").expect("seeded");
    assert_eq!(active.snapshot, WorkspaceSnapshot::starter());

    drop(store);
}

#[test]
fn adding_the_origin_columns_keeps_the_rows_already_logged() {
    let file = tempfile::NamedTempFile::new().expect("temp db");
    {
        let conn = Connection::open(file.path()).expect("open");
        let created = MIGRATIONS
            .iter()
            .position(|migration| migration.contains("CREATE TABLE decoder_log"))
            .expect("the log has a migration");
        for (i, migration) in MIGRATIONS.iter().take(created + 1).enumerate() {
            conn.execute_batch(&format!(
                "BEGIN;\n{migration}\nPRAGMA user_version = {};\nCOMMIT;",
                i + 1
            ))
            .expect("migrate");
        }
        conn.execute(
            "INSERT INTO decoder_log (at, device_set, channel, kind, freq_hz, station, \
                 summary, event) VALUES ('2026-08-09T12:00:00.000000000Z', 0, 1, 'adsb', \
                 1090000000.0, 'LEGACY', 'LEGACY', '{\"kind\":\"adsb\",\"data\":{\"icao\":\
                 \"LEGACY\",\"df\":17,\"raw\":\"8d\"}}')",
            [],
        )
        .expect("a row from before the columns");
    }

    let store = Store::open(Some(file.path())).expect("reopen");
    let (entries, total) = query(&store, &DecoderLogQuery::default());
    assert_eq!(total, 1, "the upgrade kept the row");
    assert_eq!(entries[0].node, None);
    assert_eq!(
        store
            .export_decoder_log(&DecoderLogQuery::default())
            .expect("export")
            .len(),
        1,
        "and the export still reaches it"
    );

    let scoped = |nodes: &str, sources: &str| {
        query(
            &store,
            &DecoderLogQuery {
                nodes: Some(nodes.to_owned()),
                sources: Some(sources.to_owned()),
                ..DecoderLogQuery::default()
            },
        )
        .1
    };
    assert_eq!(scoped("channel:whatever", "0:1"), 0);
    assert_eq!(scoped("channel:whatever", ""), 0);
}

#[test]
fn the_canvas_migration_clears_m6_workspaces_and_re_seeds() {
    let file = tempfile::NamedTempFile::new().expect("temp db");
    {
        let conn = Connection::open(file.path()).expect("open");
        for (i, migration) in MIGRATIONS.iter().take(4).enumerate() {
            conn.execute_batch(&format!(
                "BEGIN;\n{migration}\nPRAGMA user_version = {};\nCOMMIT;",
                i + 1
            ))
            .expect("migrate");
        }
        conn.execute(
            "INSERT INTO workspaces (name, created_at, updated_at, revision, tabs, snapshot) \
                 VALUES ('Old', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', 7, 2, \
                 '{\"version\":1,\"tabs\":[]}')",
            [],
        )
        .expect("an M6 row");
        conn.execute("UPDATE active_workspace SET workspace_id = 1", [])
            .expect("active");
    }

    let store = Store::open(Some(file.path())).expect("reopen");
    let listed = store.list_workspaces().expect("list");
    assert_eq!(listed.workspaces.len(), 1, "the M6 row is gone");
    assert_eq!(listed.workspaces[0].name, "Workspace");
    assert_eq!(listed.active, Some(listed.workspaces[0].id));
    assert_eq!(
        store
            .active_workspace()
            .expect("active")
            .expect("seeded")
            .snapshot,
        WorkspaceSnapshot::starter()
    );
}

#[test]
fn the_author_migration_keeps_the_head_and_drops_the_redo_tail() {
    let file = tempfile::NamedTempFile::new().expect("temp db");
    let id;
    {
        let store = Store::open(Some(file.path())).expect("open");
        id = store.list_workspaces().expect("list").workspaces[0].id;
        let conn = store.lock();
        let migration = MIGRATIONS
            .iter()
            .position(|migration| migration.contains("ADD COLUMN undone_by"))
            .expect("the author migration");
        conn.execute_batch(
            "DELETE FROM workspace_history; \
             ALTER TABLE workspace_history DROP COLUMN revision; \
             ALTER TABLE workspace_history DROP COLUMN author; \
             ALTER TABLE workspace_history DROP COLUMN kind; \
             ALTER TABLE workspace_history DROP COLUMN undone_by; \
             ALTER TABLE workspaces ADD COLUMN history_at INTEGER NOT NULL DEFAULT 0; \
             DROP TABLE nanovna_measurements; DROP TABLE nanovna_antennas; DROP TABLE secrets; \
             DROP TABLE accounts; DROP TABLE sessions; \
             DROP TRIGGER workspaces_unmark; ALTER TABLE workspaces DROP COLUMN upgraded; \
             DROP TRIGGER workspace_history_unmark; DROP TRIGGER workspace_state_unmark; \
             ALTER TABLE workspace_history DROP COLUMN upgraded; \
             ALTER TABLE workspace_state DROP COLUMN upgraded; \
             DROP TABLE atlas_books; DROP TABLE cps_group_radios; DROP TABLE cps_groups; \
             ALTER TABLE cps_devices DROP COLUMN written; \
             ALTER TABLE cps_devices DROP COLUMN written_at; \
             DROP TABLE sky_readings; DROP INDEX decoder_log_node; \
             ALTER TABLE decoder_log DROP COLUMN repeats;",
        )
        .expect("back to the shared history");
        let starter = serde_json::to_string(&WorkspaceSnapshot::starter()).expect("json");
        for seq in 1..=3 {
            conn.execute(
                "INSERT INTO workspace_history (workspace_id, seq, created_at, snapshot) \
                 VALUES (?1, ?2, 't', ?3)",
                params![id, seq, starter],
            )
            .expect("an old entry");
        }
        conn.execute(
            "UPDATE workspaces SET history_at = 2 WHERE id = ?1",
            params![id],
        )
        .expect("one step undone");
        conn.pragma_update(None, "user_version", migration as i64)
            .expect("rewind");
    }

    let store = Store::open(Some(file.path())).expect("reopen");
    let rows: Vec<(i64, String, Option<i64>)> = {
        let conn = store.lock();
        let mut stmt = conn
            .prepare("SELECT seq, kind, revision FROM workspace_history ORDER BY seq")
            .expect("query");
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .expect("rows")
            .collect::<Result<_, _>>()
            .expect("read")
    };
    assert_eq!(
        rows,
        vec![
            (1, "edit".to_owned(), None),
            (2, "base".to_owned(), Some(1))
        ]
    );
    assert!(!store.workspace_for(id, ME).expect("read").history.can_undo);
}
