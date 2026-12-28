use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use studio_glacier::egress_client::{scan_payload_for_secrets, sha256_hex};
use studio_seams::{
    MemoryItemInput, MemoryRecallHit, MemoryRecordKind, RedactedDeletionAudit, RepoTrustState,
};

#[derive(Debug)]
pub enum MemoryStoreError {
    Sqlite(rusqlite::Error),
    RepoAccessDenied(String),
    RepoReadOnly(String),
    OwnerCardExceeds10Lines { lines: usize },
    SecretDetectedInMemory(String),
    EmptyItemIdOrBody,
    ItemNotFound(String),
    ItemIdOwnedByAnotherRepo(String),
}

impl fmt::Display for MemoryStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for MemoryStoreError {}

impl From<rusqlite::Error> for MemoryStoreError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sqlite(value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecallOutput {
    pub hard_vetoes: Vec<MemoryRecallHit>,
    pub user_rules: Vec<MemoryRecallHit>,
    pub matched_facts: Vec<MemoryRecallHit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryItemDetail {
    pub item_id: String,
    pub repo_id: String,
    pub kind: MemoryRecordKind,
    pub entity_key: String,
    pub body: String,
    pub source_ref: String,
    pub created_at_ms: u64,
    pub expires_at_ms: Option<u64>,
    pub superseded_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeletionAuditRow {
    pub item_id: String,
    pub repo_id: String,
    pub deleted_at_ms: u64,
    pub reason: String,
    pub body_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecallTraceEntry {
    pub item_id: String,
    pub repo_id: String,
    pub kind: MemoryRecordKind,
    pub entity_key: String,
    pub body: Option<String>,
    pub rank: usize,
    pub outcome: &'static str,
    pub reason: &'static str,
    pub source_ref: String,
}

pub struct MemoryStore {
    conn: Connection,
    recall_cache: BTreeMap<String, RecallOutput>,
}

impl fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryStore")
            .field("cached_queries", &self.recall_cache.len())
            .finish_non_exhaustive()
    }
}

impl MemoryStore {
    pub fn open(path: &Path) -> Result<Self, MemoryStoreError> {
        let mut conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // Security invariant: without this SQLite only unlinks a deleted row and its text stays readable in the file.
        conn.pragma_update(None, "secure_delete", "ON")?;

        // CRASH-RECOVERY: deletable body table and FTS5 index are physically separate from redacted deletion_audit.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS repo_trust (
                repo_id TEXT PRIMARY KEY,
                trust_state TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS cross_repo_trusted (
                source_repo_id TEXT NOT NULL,
                target_repo_id TEXT NOT NULL,
                PRIMARY KEY (source_repo_id, target_repo_id)
            );
            CREATE TABLE IF NOT EXISTS memory_items (
                item_id TEXT PRIMARY KEY,
                repo_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                entity_key TEXT NOT NULL,
                body TEXT NOT NULL,
                source_ref TEXT NOT NULL,
                expires_at_ms INTEGER,
                superseded_by TEXT,
                created_at_ms INTEGER NOT NULL
            );
            CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(
                item_id UNINDEXED,
                entity_key,
                body
            );
            CREATE TABLE IF NOT EXISTS deletion_audit (
                audit_id INTEGER PRIMARY KEY AUTOINCREMENT,
                item_id TEXT NOT NULL,
                repo_id TEXT NOT NULL,
                deleted_at_ms INTEGER NOT NULL,
                reason TEXT NOT NULL
            );",
        )?;
        let has_body_digest = conn
            .prepare(
                "SELECT 1 FROM pragma_table_info('deletion_audit') WHERE name = 'body_sha256'",
            )?
            .exists([])?;
        if !has_body_digest {
            conn.execute_batch("ALTER TABLE deletion_audit ADD COLUMN body_sha256 TEXT;")?;
        }
        migrate_fts_tokenization(&mut conn)?;
        erase_text_of_earlier_deletions(&conn);
        conn.execute_batch("PRAGMA optimize;")?;

        Ok(Self {
            conn,
            recall_cache: BTreeMap::new(),
        })
    }

    pub fn get_meta(&self, key: &str) -> Result<Option<String>, MemoryStoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM memory_meta WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn set_meta(&mut self, key: &str, value: Option<&str>) -> Result<(), MemoryStoreError> {
        match value {
            Some(v) => self.conn.execute(
                "INSERT INTO memory_meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, v],
            )?,
            None => self
                .conn
                .execute("DELETE FROM memory_meta WHERE key = ?1", params![key])?,
        };
        Ok(())
    }

    pub fn set_repo_trust(
        &mut self,
        repo_id: &str,
        trust: RepoTrustState,
    ) -> Result<(), MemoryStoreError> {
        self.conn.execute(
            "INSERT INTO repo_trust (repo_id, trust_state) VALUES (?1, ?2)
             ON CONFLICT(repo_id) DO UPDATE SET trust_state = excluded.trust_state",
            params![repo_id, trust_name(trust)],
        )?;
        self.recall_cache.clear();
        Ok(())
    }

    pub fn ensure_repo_trust(
        &mut self,
        repo_id: &str,
        default_trust: RepoTrustState,
    ) -> Result<(), MemoryStoreError> {
        let inserted = self.conn.execute(
            "INSERT OR IGNORE INTO repo_trust (repo_id, trust_state) VALUES (?1, ?2)",
            params![repo_id, trust_name(default_trust)],
        )?;
        if inserted > 0 {
            self.recall_cache.clear();
        }
        Ok(())
    }

    pub fn get_repo_trust(&self, repo_id: &str) -> Result<RepoTrustState, MemoryStoreError> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT trust_state FROM repo_trust WHERE repo_id = ?1",
                params![repo_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(match raw.as_deref() {
            Some("read_write") => RepoTrustState::ReadWrite,
            Some("read_only") => RepoTrustState::ReadOnly,
            _ => RepoTrustState::Deny,
        })
    }

    pub fn allow_cross_repo_read(
        &mut self,
        requester_repo: &str,
        target_repo: &str,
    ) -> Result<(), MemoryStoreError> {
        self.conn.execute(
            "INSERT OR IGNORE INTO cross_repo_trusted (source_repo_id, target_repo_id) VALUES (?1, ?2)",
            params![requester_repo, target_repo],
        )?;
        self.recall_cache.clear();
        Ok(())
    }

    pub fn write_item(
        &mut self,
        item: &MemoryItemInput,
        env_vars: &BTreeMap<String, String>,
        now_ms: u64,
    ) -> Result<(), MemoryStoreError> {
        if item.item_id.trim().is_empty() || item.body.trim().is_empty() {
            return Err(MemoryStoreError::EmptyItemIdOrBody);
        }
        match self.get_repo_trust(&item.repo_id)? {
            RepoTrustState::ReadWrite => {}
            RepoTrustState::ReadOnly => {
                return Err(MemoryStoreError::RepoReadOnly(item.repo_id.clone()));
            }
            RepoTrustState::Deny => {
                return Err(MemoryStoreError::RepoAccessDenied(item.repo_id.clone()));
            }
        }
        if item.kind == MemoryRecordKind::OwnerCard {
            let lines = item.body.lines().count();
            if lines > 10 {
                return Err(MemoryStoreError::OwnerCardExceeds10Lines { lines });
            }
        }
        scan_payload_for_secrets(&item.body, env_vars)
            .map_err(|e| MemoryStoreError::SecretDetectedInMemory(format!("{e:?}")))?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        // Security invariant: item ids are global keys, so a write may never replace another repo's row.
        let existing_owner: Option<String> = tx
            .query_row(
                "SELECT repo_id FROM memory_items WHERE item_id = ?1",
                params![item.item_id],
                |r| r.get(0),
            )
            .optional()?;
        if existing_owner.is_some_and(|owner| owner != item.repo_id) {
            return Err(MemoryStoreError::ItemIdOwnedByAnotherRepo(
                item.item_id.clone(),
            ));
        }

        if let Some(old_id) = &item.supersedes_item_id {
            let superseded = tx.execute(
                "UPDATE memory_items SET superseded_by = ?1 WHERE item_id = ?2 AND repo_id = ?3",
                params![item.item_id, old_id, item.repo_id],
            )?;
            if superseded > 0 {
                tx.execute("DELETE FROM memory_fts WHERE item_id = ?1", params![old_id])?;
            }
        }

        tx.execute(
            "INSERT OR REPLACE INTO memory_items
             (item_id, repo_id, kind, entity_key, body, source_ref, expires_at_ms, superseded_by, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8)",
            params![
                item.item_id,
                item.repo_id,
                kind_name(item.kind),
                item.entity_key,
                item.body,
                item.source_ref,
                item.expires_at_ms.map(|v| v as i64),
                now_ms as i64,
            ],
        )?;
        tx.execute(
            "DELETE FROM memory_fts WHERE item_id = ?1",
            params![item.item_id],
        )?;
        tx.execute(
            "INSERT INTO memory_fts (item_id, entity_key, body) VALUES (?1, ?2, ?3)",
            params![
                item.item_id,
                fts_index_text(&item.entity_key),
                fts_index_text(&item.body)
            ],
        )?;
        tx.commit()?;
        self.recall_cache.clear();
        Ok(())
    }

    pub fn unsay_or_delete(
        &mut self,
        requester_repo: &str,
        item_id: &str,
        reason: &str,
        now_ms: u64,
    ) -> Result<RedactedDeletionAudit, MemoryStoreError> {
        match self.get_repo_trust(requester_repo)? {
            RepoTrustState::ReadWrite => {}
            RepoTrustState::ReadOnly => {
                return Err(MemoryStoreError::RepoReadOnly(requester_repo.to_string()));
            }
            RepoTrustState::Deny => {
                return Err(MemoryStoreError::RepoAccessDenied(
                    requester_repo.to_string(),
                ));
            }
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Security invariant: an item owned by another repo is reported as not found, never deleted or revealed.
        let owned: Option<String> = tx
            .query_row(
                "SELECT repo_id FROM memory_items WHERE item_id = ?1 AND repo_id = ?2",
                params![item_id, requester_repo],
                |r| r.get(0),
            )
            .optional()?;
        let Some(repo_id) = owned else {
            return Err(MemoryStoreError::ItemNotFound(item_id.to_string()));
        };
        let body: String = tx.query_row(
            "SELECT body FROM memory_items WHERE item_id = ?1",
            params![item_id],
            |r| r.get(0),
        )?;
        let body_sha256 = sha256_hex(body.as_bytes());

        // Security invariant: physically wipe body from primary table and FTS5 index; log only redacted metadata.
        tx.execute(
            "DELETE FROM memory_items WHERE item_id = ?1 AND repo_id = ?2",
            params![item_id, repo_id],
        )?;
        tx.execute(
            "DELETE FROM memory_fts WHERE item_id = ?1",
            params![item_id],
        )?;
        tx.execute(
            "INSERT INTO deletion_audit (item_id, repo_id, deleted_at_ms, reason, body_sha256) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![item_id, repo_id, now_ms as i64, reason, body_sha256],
        )?;
        tx.commit()?;
        let _ = empty_write_ahead_log(&self.conn);
        self.recall_cache.clear();

        Ok(RedactedDeletionAudit {
            item_id: item_id.to_string(),
            repo_id,
            deleted_at_ms: now_ms,
            reason: reason.to_string(),
        })
    }

    pub fn recall(
        &mut self,
        requester_repo: &str,
        query: &str,
        now_ms: u64,
    ) -> Result<RecallOutput, MemoryStoreError> {
        self.recall_with(requester_repo, &sanitize_fts_query(query), "all", now_ms)
    }

    pub fn recall_relevant(
        &mut self,
        requester_repo: &str,
        free_text: &str,
        now_ms: u64,
    ) -> Result<RecallOutput, MemoryStoreError> {
        self.recall_with(
            requester_repo,
            &any_term_fts_query(free_text),
            "any",
            now_ms,
        )
    }

    fn recall_with(
        &mut self,
        requester_repo: &str,
        sanitized_query: &str,
        mode: &str,
        now_ms: u64,
    ) -> Result<RecallOutput, MemoryStoreError> {
        if self.get_repo_trust(requester_repo)? == RepoTrustState::Deny {
            return Err(MemoryStoreError::RepoAccessDenied(
                requester_repo.to_string(),
            ));
        }

        let cache_key = format!("{requester_repo}|{mode}|{sanitized_query}|{now_ms}");
        if let Some(hit) = self.recall_cache.get(&cache_key) {
            return Ok(hit.clone());
        }

        let allowed_repos = self.allowed_read_repos(requester_repo)?;
        let mut hard_vetoes = Vec::new();
        let mut user_rules = Vec::new();
        let mut vetoed_entities: BTreeSet<String> = BTreeSet::new();

        for repo in &allowed_repos {
            let mut stmt = self.conn.prepare(
                "SELECT item_id, repo_id, kind, entity_key, body, source_ref
                 FROM memory_items
                 WHERE repo_id = ?1
                   AND kind IN ('hard_veto', 'user_rule')
                   AND superseded_by IS NULL
                   AND (expires_at_ms IS NULL OR expires_at_ms >= ?2)
                 ORDER BY created_at_ms ASC",
            )?;
            let rows = stmt.query_map(params![repo, now_ms as i64], map_hit)?;
            for r in rows {
                let hit = r?;
                if hit.kind == MemoryRecordKind::HardVeto {
                    vetoed_entities.insert(hit.entity_key.clone());
                    hard_vetoes.push(hit);
                } else {
                    user_rules.push(hit);
                }
            }
        }

        let mut matched_facts = Vec::new();
        if !sanitized_query.is_empty() {
            let mut stmt = self.conn.prepare(
                "SELECT m.item_id, m.repo_id, m.kind, m.entity_key, m.body, m.source_ref
                 FROM memory_fts f
                 JOIN memory_items m ON m.item_id = f.item_id
                 WHERE memory_fts MATCH ?1
                   AND m.kind NOT IN ('hard_veto', 'user_rule')
                   AND m.superseded_by IS NULL
                   AND (m.expires_at_ms IS NULL OR m.expires_at_ms >= ?2)
                 ORDER BY bm25(memory_fts) ASC",
            )?;
            let rows = stmt.query_map(params![sanitized_query, now_ms as i64], map_hit)?;

            for r in rows {
                let hit = r?;
                if !allowed_repos.contains(&hit.repo_id) {
                    continue;
                }
                if vetoed_entities.contains(&hit.entity_key) {
                    continue;
                }
                matched_facts.push(hit);
            }
        }

        let out = RecallOutput {
            hard_vetoes,
            user_rules,
            matched_facts,
        };
        self.recall_cache.insert(cache_key, out.clone());
        Ok(out)
    }

    pub fn list_active_items_for_repo(
        &self,
        repo_id: &str,
        now_ms: u64,
    ) -> Result<Vec<MemoryRecallHit>, MemoryStoreError> {
        if self.get_repo_trust(repo_id)? == RepoTrustState::Deny {
            return Err(MemoryStoreError::RepoAccessDenied(repo_id.to_string()));
        }
        let mut stmt = self.conn.prepare(
            "SELECT item_id, repo_id, kind, entity_key, body, source_ref
             FROM memory_items
             WHERE repo_id = ?1
               AND superseded_by IS NULL
               AND (expires_at_ms IS NULL OR expires_at_ms >= ?2)
             ORDER BY created_at_ms ASC",
        )?;
        let rows = stmt
            .query_map(params![repo_id, now_ms as i64], map_hit)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn deletion_audits(&self) -> Result<Vec<RedactedDeletionAudit>, MemoryStoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT item_id, repo_id, deleted_at_ms, reason FROM deletion_audit ORDER BY audit_id ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(RedactedDeletionAudit {
                    item_id: r.get(0)?,
                    repo_id: r.get(1)?,
                    deleted_at_ms: r.get::<_, i64>(2)? as u64,
                    reason: r.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn was_deleted(&self, item_id: &str) -> Result<bool, MemoryStoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM deletion_audit WHERE item_id = ?1)
                AND NOT EXISTS (SELECT 1 FROM memory_items WHERE item_id = ?1)",
            params![item_id],
            |r| r.get(0),
        )?)
    }

    pub fn raw_fts_count_for_item(&self, item_id: &str) -> Result<i64, MemoryStoreError> {
        let c: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM memory_fts WHERE item_id = ?1",
            params![item_id],
            |r| r.get(0),
        )?;
        Ok(c)
    }

    pub fn list_items_detailed(
        &self,
        repo_id: &str,
    ) -> Result<Vec<MemoryItemDetail>, MemoryStoreError> {
        if self.get_repo_trust(repo_id)? == RepoTrustState::Deny {
            return Err(MemoryStoreError::RepoAccessDenied(repo_id.to_string()));
        }
        let mut stmt = self.conn.prepare(
            "SELECT item_id, repo_id, kind, entity_key, body, source_ref, created_at_ms, expires_at_ms, superseded_by
             FROM memory_items WHERE repo_id = ?1 ORDER BY created_at_ms ASC, item_id ASC",
        )?;
        let rows = stmt
            .query_map(params![repo_id], |r| {
                let kind: String = r.get(2)?;
                Ok(MemoryItemDetail {
                    item_id: r.get(0)?,
                    repo_id: r.get(1)?,
                    kind: parse_kind(&kind),
                    entity_key: r.get(3)?,
                    body: r.get(4)?,
                    source_ref: r.get(5)?,
                    created_at_ms: r.get::<_, i64>(6)? as u64,
                    expires_at_ms: r.get::<_, Option<i64>>(7)?.map(|v| v as u64),
                    superseded_by: r.get(8)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn deletion_audits_for_repo(
        &self,
        repo_id: &str,
    ) -> Result<Vec<DeletionAuditRow>, MemoryStoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT item_id, repo_id, deleted_at_ms, reason, body_sha256
             FROM deletion_audit WHERE repo_id = ?1 ORDER BY audit_id ASC",
        )?;
        let rows = stmt
            .query_map(params![repo_id], |r| {
                Ok(DeletionAuditRow {
                    item_id: r.get(0)?,
                    repo_id: r.get(1)?,
                    deleted_at_ms: r.get::<_, i64>(2)? as u64,
                    reason: r.get(3)?,
                    body_sha256: r.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn revoke_cross_repo_read(
        &mut self,
        requester_repo: &str,
        target_repo: &str,
    ) -> Result<(), MemoryStoreError> {
        self.conn.execute(
            "DELETE FROM cross_repo_trusted WHERE source_repo_id = ?1 AND target_repo_id = ?2",
            params![requester_repo, target_repo],
        )?;
        self.recall_cache.clear();
        Ok(())
    }

    pub fn cross_repo_trusted_for(
        &self,
        requester_repo: &str,
    ) -> Result<Vec<String>, MemoryStoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT target_repo_id FROM cross_repo_trusted WHERE source_repo_id = ?1 ORDER BY target_repo_id",
        )?;
        let rows = stmt
            .query_map(params![requester_repo], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn recall_trace(
        &self,
        requester_repo: &str,
        free_text: &str,
        now_ms: u64,
    ) -> Result<Vec<RecallTraceEntry>, MemoryStoreError> {
        if self.get_repo_trust(requester_repo)? == RepoTrustState::Deny {
            return Err(MemoryStoreError::RepoAccessDenied(
                requester_repo.to_string(),
            ));
        }
        let allowed = self.allowed_read_repos(requester_repo)?;
        let mut vetoed: BTreeSet<String> = BTreeSet::new();
        let mut out = Vec::new();
        for repo in &allowed {
            let mut stmt = self.conn.prepare(
                "SELECT item_id, repo_id, kind, entity_key, body, expires_at_ms, source_ref
                 FROM memory_items
                 WHERE repo_id = ?1 AND kind IN ('hard_veto', 'user_rule') AND superseded_by IS NULL
                 ORDER BY created_at_ms ASC",
            )?;
            let rows = stmt.query_map(params![repo], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                    r.get::<_, String>(6)?,
                ))
            })?;
            for row in rows {
                let (item_id, repo_id, kind, entity_key, body, expires, source_ref) = row?;
                let expired = expires.is_some_and(|e| e < now_ms as i64);
                let kind = parse_kind(&kind);
                if !expired && kind == MemoryRecordKind::HardVeto {
                    vetoed.insert(entity_key.clone());
                }
                out.push(RecallTraceEntry {
                    item_id,
                    repo_id,
                    kind,
                    entity_key,
                    body: Some(body),
                    rank: 0,
                    outcome: if expired { "ignored" } else { "standing" },
                    reason: if expired {
                        "ttl_expired"
                    } else {
                        "always_injected"
                    },
                    source_ref,
                });
            }
        }
        let query = any_term_fts_query(free_text);
        if query.is_empty() {
            return Ok(out);
        }
        let mut stmt = self.conn.prepare(
            "SELECT m.item_id, m.repo_id, m.kind, m.entity_key, m.body, m.expires_at_ms, m.superseded_by, t.trust_state, m.source_ref
             FROM memory_fts f
             JOIN memory_items m ON m.item_id = f.item_id
             LEFT JOIN repo_trust t ON t.repo_id = m.repo_id
             WHERE memory_fts MATCH ?1 AND m.kind NOT IN ('hard_veto', 'user_rule')
             ORDER BY bm25(memory_fts) ASC
             LIMIT 50",
        )?;
        let rows = stmt.query_map(params![query], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<i64>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, String>(8)?,
            ))
        })?;
        let mut rank = 0;
        for row in rows {
            let (item_id, repo_id, kind, entity_key, body, expires, superseded, trust, source_ref) =
                row?;
            let foreign = !allowed.contains(&repo_id);
            let reason = if foreign && trust.as_deref() == Some("deny") {
                "repo_trust_denied"
            } else if foreign {
                "cross_repo_not_whitelisted"
            } else if superseded.is_some() {
                "superseded"
            } else if expires.is_some_and(|e| e < now_ms as i64) {
                "ttl_expired"
            } else if vetoed.contains(&entity_key) {
                "hard_veto_excluded"
            } else {
                "matched"
            };
            let matched = reason == "matched";
            if matched {
                rank += 1;
            }
            out.push(RecallTraceEntry {
                item_id: if foreign { String::new() } else { item_id },
                // Security invariant: the trace never reveals the body of an unreadable repo.
                body: if foreign { None } else { Some(body) },
                repo_id: if foreign { String::new() } else { repo_id },
                kind: parse_kind(&kind),
                entity_key: if foreign { String::new() } else { entity_key },
                rank: if matched { rank } else { 0 },
                outcome: if matched { "recalled" } else { "ignored" },
                reason,
                source_ref: if foreign { String::new() } else { source_ref },
            });
        }
        Ok(out)
    }

    fn allowed_read_repos(
        &self,
        requester_repo: &str,
    ) -> Result<BTreeSet<String>, MemoryStoreError> {
        let mut allowed = BTreeSet::new();
        allowed.insert(requester_repo.to_string());
        let mut stmt = self.conn.prepare(
            "SELECT c.target_repo_id
             FROM cross_repo_trusted c
             JOIN repo_trust t ON t.repo_id = c.target_repo_id
             WHERE c.source_repo_id = ?1 AND t.trust_state != 'deny'",
        )?;
        let rows = stmt
            .query_map(params![requester_repo], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        for target in rows {
            allowed.insert(target);
        }
        Ok(allowed)
    }
}

fn map_hit(r: &rusqlite::Row<'_>) -> Result<MemoryRecallHit, rusqlite::Error> {
    let kind_str: String = r.get(2)?;
    Ok(MemoryRecallHit {
        item_id: r.get(0)?,
        repo_id: r.get(1)?,
        kind: parse_kind(&kind_str),
        entity_key: r.get(3)?,
        body: r.get(4)?,
        source_ref: r.get(5)?,
    })
}

const FTS_TOKENIZATION_VERSION: &str = "cjk_bigram_v1";

fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{3040}'..='\u{30FF}'
        | '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}'
        | '\u{AC00}'..='\u{D7AF}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{20000}'..='\u{2FA1F}')
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn cjk_grams(run: &[char], with_unigrams: bool) -> Vec<String> {
    let mut out = Vec::new();
    if with_unigrams || run.len() == 1 {
        out.extend(run.iter().map(|c| c.to_string()));
    }
    out.extend(run.windows(2).map(|w| w.iter().collect::<String>()));
    out
}

// RATIONALE: FTS5 unicode61 keeps a whole CJK run as one token, so "记忆检索" never matches "检索"; runs are indexed as unigrams plus overlapping bigrams instead (F07-01).
fn fts_terms(raw: &str, for_index: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut run: Vec<char> = Vec::new();
    let flush_word = |word: &mut String, out: &mut Vec<String>| {
        if !word.is_empty() {
            out.push(std::mem::take(word));
        }
    };
    for c in raw.chars() {
        if is_cjk(c) {
            flush_word(&mut word, &mut out);
            run.push(c);
        } else {
            if !run.is_empty() {
                out.extend(cjk_grams(&run, for_index));
                run.clear();
            }
            if is_word(c) {
                word.push(c);
            } else {
                flush_word(&mut word, &mut out);
            }
        }
    }
    flush_word(&mut word, &mut out);
    if !run.is_empty() {
        out.extend(cjk_grams(&run, for_index));
    }
    out
}

fn fts_index_text(raw: &str) -> String {
    fts_terms(raw, true).join(" ")
}

fn quote_term(t: &str) -> String {
    format!("\"{}\"", t.replace('"', ""))
}

fn sanitize_fts_query(raw: &str) -> String {
    let mut seen = BTreeSet::new();
    fts_terms(raw, false)
        .into_iter()
        .filter(|t| seen.insert(t.clone()))
        .take(64)
        .map(|t| quote_term(&t))
        .collect::<Vec<_>>()
        .join(" ")
}

fn any_term_fts_query(raw: &str) -> String {
    let mut seen = BTreeSet::new();
    fts_terms(raw, false)
        .into_iter()
        .filter(|t| seen.insert(t.clone()))
        .take(32)
        .map(|t| quote_term(&t))
        .collect::<Vec<_>>()
        .join(" OR ")
}

// OS-INVARIANT: the one-time rebuild runs only when the stored tokenization version differs; queries never delete or rebuild the index.
fn migrate_fts_tokenization(conn: &mut Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS memory_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )?;
    let current: Option<String> = conn
        .query_row(
            "SELECT value FROM memory_meta WHERE key = 'fts_tokenization'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if current.as_deref() == Some(FTS_TOKENIZATION_VERSION) {
        return Ok(());
    }
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM memory_fts", [])?;
    {
        let mut stmt = tx.prepare(
            "SELECT item_id, entity_key, body FROM memory_items WHERE superseded_by IS NULL",
        )?;
        let rows: Vec<(String, String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        for (id, key, body) in rows {
            tx.execute(
                "INSERT INTO memory_fts (item_id, entity_key, body) VALUES (?1, ?2, ?3)",
                params![id, fts_index_text(&key), fts_index_text(&body)],
            )?;
        }
    }
    tx.execute(
        "INSERT INTO memory_meta (key, value) VALUES ('fts_tokenization', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![FTS_TOKENIZATION_VERSION],
    )?;
    tx.commit()
}

const ERASURE_VERSION: &str = "1";

// RATIONALE: files written by older versions still hold deleted text in free pages and in the word index, so they are rewritten once. A failure, such as a full disk, must not keep the memory closed; it is tried again at the next start.
fn erase_text_of_earlier_deletions(conn: &Connection) {
    let _ = (|| {
        let done: Option<String> = conn
            .query_row(
                "SELECT value FROM memory_meta WHERE key = 'erasure'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if done.as_deref() == Some(ERASURE_VERSION) {
            return Ok(());
        }
        conn.execute_batch(
            "INSERT INTO memory_fts (memory_fts, rank) VALUES ('secure-delete', 1);
             INSERT INTO memory_fts (memory_fts) VALUES ('rebuild');
             VACUUM;",
        )?;
        empty_write_ahead_log(conn)?;
        conn.execute(
            "INSERT INTO memory_meta (key, value) VALUES ('erasure', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![ERASURE_VERSION],
        )?;
        Ok::<(), rusqlite::Error>(())
    })();
}

// OS-INVARIANT: the write-ahead log keeps earlier versions of a page until it is emptied, and SQLite does that by itself only much later.
fn empty_write_ahead_log(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
}

fn trust_name(t: RepoTrustState) -> &'static str {
    match t {
        RepoTrustState::ReadWrite => "read_write",
        RepoTrustState::ReadOnly => "read_only",
        RepoTrustState::Deny => "deny",
    }
}

fn kind_name(k: MemoryRecordKind) -> &'static str {
    match k {
        MemoryRecordKind::UserRule => "user_rule",
        MemoryRecordKind::HardVeto => "hard_veto",
        MemoryRecordKind::VerifiedFact => "verified_fact",
        MemoryRecordKind::Preference => "preference",
        MemoryRecordKind::OwnerCard => "owner_card",
    }
}

fn parse_kind(raw: &str) -> MemoryRecordKind {
    match raw {
        "user_rule" => MemoryRecordKind::UserRule,
        "hard_veto" => MemoryRecordKind::HardVeto,
        "verified_fact" => MemoryRecordKind::VerifiedFact,
        "preference" => MemoryRecordKind::Preference,
        _ => MemoryRecordKind::OwnerCard,
    }
}
