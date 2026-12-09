use super::map_files_err;
use rusqlite::params;
use std::collections::BTreeMap;
use telar_core::trail::StoreError;
use telar_powers::files::GrantedSqlite;

const INIT_STUCK_NOTICE_REPLIES_SQL: &str = "CREATE TABLE IF NOT EXISTS stuck_notice_replies (message_id TEXT PRIMARY KEY NOT NULL, binding TEXT NOT NULL, reply TEXT NOT NULL) STRICT";
const UPSERT_REPLY_SQL: &str =
    "INSERT OR REPLACE INTO stuck_notice_replies (message_id, binding, reply) VALUES (?1, ?2, ?3)";
const DELETE_REPLY_SQL: &str = "DELETE FROM stuck_notice_replies WHERE message_id = ?1";
const SELECT_REPLIES_SQL: &str =
    "SELECT message_id, binding, reply FROM stuck_notice_replies ORDER BY message_id";
const HAS_TABLE_SQL: &str =
    "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'stuck_notice_replies'";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredNoticeReply {
    pub binding: String,
    pub reply: String,
}

#[derive(Debug)]
pub struct StuckNoticeReplyStore {
    db: GrantedSqlite,
    has_table: bool,
}

impl StuckNoticeReplyStore {
    pub fn open(mut db: GrantedSqlite) -> Result<Self, StoreError> {
        db.with_transaction(|tx| {
            tx.execute(INIT_STUCK_NOTICE_REPLIES_SQL, &[])?;
            Ok(())
        })
        .map_err(|err| map_files_err(&err))?;
        Ok(Self {
            db,
            has_table: true,
        })
    }

    pub fn open_existing(db: GrantedSqlite) -> Result<Self, StoreError> {
        let tables = db
            .query_rows(HAS_TABLE_SQL, &[], |row| row.get::<_, String>(0))
            .map_err(|err| map_files_err(&err))?;
        Ok(Self {
            db,
            has_table: !tables.is_empty(),
        })
    }

    pub fn record(
        &mut self,
        message_id: &str,
        binding: &str,
        reply: &str,
    ) -> Result<(), StoreError> {
        self.db
            .with_transaction(|tx| {
                tx.execute(UPSERT_REPLY_SQL, params![message_id, binding, reply])?;
                Ok(())
            })
            .map_err(|err| map_files_err(&err))
    }

    pub fn remove(&mut self, message_id: &str) -> Result<(), StoreError> {
        if !self.has_table {
            return Ok(());
        }
        self.db
            .with_transaction(|tx| {
                tx.execute(DELETE_REPLY_SQL, params![message_id])?;
                Ok(())
            })
            .map_err(|err| map_files_err(&err))
    }

    pub fn read_all(&self) -> Result<BTreeMap<String, StoredNoticeReply>, StoreError> {
        if !self.has_table {
            return Ok(BTreeMap::new());
        }
        let rows = self
            .db
            .query_rows(SELECT_REPLIES_SQL, &[], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    StoredNoticeReply {
                        binding: row.get(1)?,
                        reply: row.get(2)?,
                    },
                ))
            })
            .map_err(|err| map_files_err(&err))?;
        Ok(rows.into_iter().collect())
    }
}
