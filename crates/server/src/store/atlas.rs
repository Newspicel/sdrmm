use rusqlite::{OptionalExtension, params};

use super::{Store, StoreError, now_rfc3339};

impl Store {
    /// Keeps what an atlas holds, unless its workspace was deleted since.
    pub(crate) fn save_atlas(
        &self,
        workspace: i64,
        node: &str,
        book: &str,
    ) -> Result<(), StoreError> {
        self.lock().execute(
            "INSERT INTO atlas_books (workspace_id, node, saved_at, book) \
             SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM workspaces WHERE id = ?1) \
             ON CONFLICT (workspace_id, node) \
             DO UPDATE SET saved_at = excluded.saved_at, book = excluded.book",
            params![workspace, node, now_rfc3339(), book],
        )?;
        Ok(())
    }

    pub(crate) fn atlas_book(
        &self,
        workspace: i64,
        node: &str,
    ) -> Result<Option<String>, StoreError> {
        Ok(self
            .lock()
            .query_row(
                "SELECT book FROM atlas_books WHERE workspace_id = ?1 AND node = ?2",
                params![workspace, node],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub(crate) fn clear_atlas(&self, workspace: i64, node: &str) -> Result<(), StoreError> {
        self.lock().execute(
            "DELETE FROM atlas_books WHERE workspace_id = ?1 AND node = ?2",
            params![workspace, node],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::WorkspaceSnapshot;

    use super::*;

    fn store() -> (Store, i64) {
        let store = Store::open(None).expect("a store");
        let workspace = store
            .create_workspace("atlas", &WorkspaceSnapshot::empty())
            .expect("a workspace");
        (store, workspace)
    }

    #[test]
    fn a_saved_atlas_replaces_the_one_before_it() {
        let (store, workspace) = store();
        assert_eq!(store.atlas_book(workspace, "atlas").expect("read"), None);
        store.save_atlas(workspace, "atlas", "one").expect("save");
        store.save_atlas(workspace, "atlas", "two").expect("save");
        store.save_atlas(workspace, "other", "three").expect("save");
        assert_eq!(
            store
                .atlas_book(workspace, "atlas")
                .expect("read")
                .as_deref(),
            Some("two")
        );
        store.clear_atlas(workspace, "atlas").expect("clear");
        assert_eq!(store.atlas_book(workspace, "atlas").expect("read"), None);
        assert_eq!(
            store
                .atlas_book(workspace, "other")
                .expect("read")
                .as_deref(),
            Some("three")
        );
    }

    #[test]
    fn an_atlas_goes_with_its_workspace_and_is_not_kept_for_a_deleted_one() {
        let (store, workspace) = store();
        store.save_atlas(workspace, "atlas", "one").expect("save");
        store.delete_workspace(workspace).expect("delete");
        assert_eq!(store.atlas_book(workspace, "atlas").expect("read"), None);
        store.save_atlas(workspace, "atlas", "late").expect("save");
        assert_eq!(store.atlas_book(workspace, "atlas").expect("read"), None);
    }
}
