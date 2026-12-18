use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags};

use crate::startup_log;

fn wal_path(db_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}-wal", db_path.to_string_lossy()))
}

fn shm_path(db_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}-shm", db_path.to_string_lossy()))
}

fn remove_wal_shm(db_path: &Path) {
    let _ = std::fs::remove_file(wal_path(db_path));
    let _ = std::fs::remove_file(shm_path(db_path));
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn corrupt_backup_path(db_path: &Path) -> PathBuf {
    db_path.with_extension(format!("corrupt.{}.db", now_secs()))
}

/// 清理「更新构建的迁移记录」之前的整库备份（带时间戳，随时可恢复）。
fn premigrate_backup_path(db_path: &Path) -> PathBuf {
    db_path.with_extension(format!("premigrate.{}.db", now_secs()))
}

fn open_db(db_path: &Path) -> Result<Connection, String> {
    Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )
    .map_err(|e| format!("open failed: {e}"))
}

fn checkpoint_and_check(conn: &Connection) -> Result<(), String> {
    conn.pragma_update(None, "wal_checkpoint", "TRUNCATE")
        .map_err(|e| format!("wal_checkpoint failed: {e}"))?;

    let check: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(|e| format!("integrity_check failed: {e}"))?;

    if check != "ok" {
        return Err(format!("integrity_check: {check}"));
    }
    Ok(())
}

/// DELETE 模式：数据直接写入主库，不依赖 WAL 文件，更适合「直接关机」场景。
fn apply_safe_pragmas(conn: &Connection) -> Result<(), String> {
    conn.pragma_update(None, "journal_mode", "DELETE")
        .map_err(|e| format!("journal_mode failed: {e}"))?;
    conn.pragma_update(None, "synchronous", "FULL")
        .map_err(|e| format!("synchronous failed: {e}"))?;
    Ok(())
}

fn finalize_open(conn: &Connection) -> Result<(), String> {
    checkpoint_and_check(conn)?;
    apply_safe_pragmas(conn)?;
    Ok(())
}

fn backup_corrupt_db(db_path: &Path) -> Result<PathBuf, String> {
    remove_wal_shm(db_path);
    let backup = corrupt_backup_path(db_path);
    std::fs::rename(db_path, &backup).map_err(|e| format!("backup rename failed: {e}"))?;
    Ok(backup)
}

/// 启动前维护：WAL 整理、完整性检查；损坏时自动备份并重建空库。
///
/// `known_migrations` 是本构建 `migrations()` 认识的全部版本号。数据库若被更新的构建
/// 升级过（`_sqlx_migrations` 里出现本构建没有的版本），sqlx 加载时会报
/// `migration N was previously applied but is missing in the resolved migrations` 并拒绝启动；
/// 这里在 sqlx 加载之前先把版本对齐（见 `reconcile_migrations`），新旧构建可共用同一个 workhub.db。
pub fn prepare_database(known_migrations: &[i64]) {
    let Some(dir) = startup_log::log_dir() else {
        startup_log::write("db: skip (no app data dir)");
        return;
    };

    let _ = std::fs::create_dir_all(&dir);
    let db_path = dir.join("workhub.db");

    if !db_path.exists() {
        startup_log::write("db: creating new database with safe journal mode");
        if let Ok(conn) = open_db(&db_path) {
            let _ = apply_safe_pragmas(&conn);
        }
        return;
    }

    match maintain_existing_db(&db_path) {
        Ok(()) => {
            startup_log::write("db: prepare ok");
            let max_known = known_migrations.iter().copied().max().unwrap_or(0);
            log_migration_state(&db_path, max_known);
            if let Err(e) = reconcile_migrations(&db_path, known_migrations) {
                startup_log::write(&format!("db: migration reconcile error: {e}"));
            }
        }
        Err(e) => startup_log::write(&format!("db: prepare error: {e}")),
    }
}

/// 启动日志里记录「库里已应用的迁移最高版本 vs 本构建认识的最高版本」，便于排查版本错配。
fn log_migration_state(db_path: &Path, max_known: i64) {
    let Ok(conn) = open_db(db_path) else {
        return;
    };
    let applied = conn
        .query_row("SELECT MAX(version) FROM _sqlx_migrations", [], |row| {
            row.get::<_, Option<i64>>(0)
        })
        .ok()
        .flatten();
    match applied {
        Some(v) => startup_log::write(&format!(
            "db: migration applied max=v{v}, this build max=v{max_known}"
        )),
        None => startup_log::write(&format!(
            "db: no applied migrations yet, this build max=v{max_known}"
        )),
    }
}

/// 侧表：暂存「被旧构建挪出来的、更新构建写下的迁移记录」。
/// 列与原样照搬 `_sqlx_migrations`（含 checksum），等认识该版本的构建启动时再逐行写回，
/// 这样 `ALTER TABLE ... ADD COLUMN` 这类不可重入的脚本不会被重复执行。
const HEAL_TABLE: &str = "_workhub_heal";

fn table_exists(conn: &Connection, name: &str) -> Result<bool, String> {
    conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        rusqlite::params![name],
        |row| row.get::<_, i64>(0),
    )
    .map(|count| count > 0)
    .map_err(|e| format!("scan tables failed: {e}"))
}

/// 一行迁移记录，六个列按 `_sqlx_migrations` 的原始值搬运（不重算、不改写）。
struct MigrationRecord {
    version: i64,
    description: String,
    installed_on: rusqlite::types::Value,
    success: rusqlite::types::Value,
    checksum: rusqlite::types::Value,
    execution_time: rusqlite::types::Value,
}

fn read_migration_records(conn: &Connection, sql: &str) -> Result<Vec<MigrationRecord>, String> {
    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| format!("read migration records failed: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            Ok(MigrationRecord {
                version: row.get(0)?,
                description: row.get(1)?,
                installed_on: row.get(2)?,
                success: row.get(3)?,
                checksum: row.get(4)?,
                execution_time: row.get(5)?,
            })
        })
        .map_err(|e| format!("read migration records failed: {e}"))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| format!("read migration record failed: {e}"))?);
    }
    Ok(out)
}

const MIGRATION_COLUMNS: &str =
    "version, description, installed_on, success, checksum, execution_time";

/// 启动时的迁移版本对齐（在 sqlx 加载数据库之前跑），让新旧构建能共用同一个 workhub.db：
///
/// 1. 库里有本构建不认识的记录（版本号不在 `known` 里 ⇒ 库被更新的构建升级过）：
///    先整库备份为 `workhub.premigrate.<ts>.db`，再把这些记录原样挪进 `_workhub_heal`。
///    表结构和数据一个字都不动，sqlx 也不会再报版本缺失，旧构建照常打开。
/// 2. `_workhub_heal` 里有本构建认识、但 `_sqlx_migrations` 里缺记录的版本（旧构建挪走的）：
///    连 checksum 一起写回 `_sqlx_migrations`，等价于「当时已经跑过」，脚本不会重跑。
fn reconcile_migrations(db_path: &Path, known: &[i64]) -> Result<(), String> {
    let conn = open_db(db_path)?;

    if !table_exists(&conn, "_sqlx_migrations")? {
        // 迁移表还不存在（sqlx 尚未建库）：侧表只可能是历史残留，直接丢
        if table_exists(&conn, HEAL_TABLE)? {
            conn.execute_batch(&format!("DROP TABLE IF EXISTS {HEAL_TABLE};"))
                .map_err(|e| format!("drop heal table failed: {e}"))?;
            startup_log::write("db: dropped stale heal table (no _sqlx_migrations yet)");
        }
        return Ok(());
    }

    let known_set: std::collections::HashSet<i64> = known.iter().copied().collect();
    let max_known = known.iter().copied().max().unwrap_or(0);
    let applied = read_migration_records(
        &conn,
        &format!("SELECT {MIGRATION_COLUMNS} FROM _sqlx_migrations ORDER BY version"),
    )?;
    let applied_versions: std::collections::HashSet<i64> =
        applied.iter().map(|record| record.version).collect();

    // 1) 更新的记录 → 挪进侧表
    let newer: Vec<&MigrationRecord> = applied
        .iter()
        .filter(|record| !known_set.contains(&record.version))
        .collect();
    if !newer.is_empty() {
        let backup = premigrate_backup_path(db_path);
        std::fs::copy(db_path, &backup).map_err(|e| format!("premigrate backup failed: {e}"))?;
        conn.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS {HEAL_TABLE} (
               version BIGINT PRIMARY KEY,
               description TEXT NOT NULL,
               installed_on TIMESTAMP NOT NULL,
               success BOOLEAN NOT NULL,
               checksum BLOB NOT NULL,
               execution_time BIGINT NOT NULL,
               healed_at BIGINT NOT NULL
             );"
        ))
        .map_err(|e| format!("create heal table failed: {e}"))?;

        let now = now_secs() as i64;
        conn.execute_batch("BEGIN IMMEDIATE")
            .map_err(|e| format!("begin heal tx failed: {e}"))?;
        let staged: Result<(), String> = (|| {
            let mut insert = conn
                .prepare(&format!(
                    "INSERT OR REPLACE INTO {HEAL_TABLE}
                       ({MIGRATION_COLUMNS}, healed_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"
                ))
                .map_err(|e| format!("prepare heal insert failed: {e}"))?;
            let mut delete = conn
                .prepare("DELETE FROM _sqlx_migrations WHERE version = ?1")
                .map_err(|e| format!("prepare heal delete failed: {e}"))?;
            for record in &newer {
                insert
                    .execute(rusqlite::params![
                        record.version,
                        record.description,
                        record.installed_on,
                        record.success,
                        record.checksum,
                        record.execution_time,
                        now
                    ])
                    .map_err(|e| format!("stage migration record failed: {e}"))?;
                delete
                    .execute(rusqlite::params![record.version])
                    .map_err(|e| format!("unregister newer migration failed: {e}"))?;
            }
            Ok(())
        })();
        match staged {
            Ok(()) => conn
                .execute_batch("COMMIT")
                .map_err(|e| format!("commit heal tx failed: {e}"))?,
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }

        let moved: Vec<i64> = newer.iter().map(|record| record.version).collect();
        startup_log::write(&format!(
            "db: newer migrations {moved:?} moved aside (this build knows up to v{max_known}); \
             backup={}; schema untouched",
            backup.display()
        ));
    }

    // 2) 侧表里本构建认识的版本 → 写回迁移表（等价于当时已应用，脚本不重跑）
    if !table_exists(&conn, HEAL_TABLE)? {
        return Ok(());
    }
    let healed = read_migration_records(
        &conn,
        &format!("SELECT {MIGRATION_COLUMNS} FROM {HEAL_TABLE} ORDER BY version"),
    )?;
    if healed.is_empty() {
        return Ok(());
    }

    let mut restored: Vec<i64> = Vec::new();
    let mut insert = conn
        .prepare(&format!(
            "INSERT OR REPLACE INTO _sqlx_migrations ({MIGRATION_COLUMNS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
        ))
        .map_err(|e| format!("prepare restore insert failed: {e}"))?;
    let mut forget = conn
        .prepare(&format!("DELETE FROM {HEAL_TABLE} WHERE version = ?1"))
        .map_err(|e| format!("prepare heal cleanup failed: {e}"))?;
    for record in &healed {
        if !known_set.contains(&record.version) {
            // 本构建同样不认识：继续留在侧表，等认识的构建处理
            continue;
        }
        if !applied_versions.contains(&record.version) {
            insert
                .execute(rusqlite::params![
                    record.version,
                    record.description,
                    record.installed_on,
                    record.success,
                    record.checksum,
                    record.execution_time
                ])
                .map_err(|e| format!("restore migration record failed: {e}"))?;
            restored.push(record.version);
        }
        forget
            .execute(rusqlite::params![record.version])
            .map_err(|e| format!("heal cleanup failed: {e}"))?;
    }
    if !restored.is_empty() {
        startup_log::write(&format!(
            "db: restored migration records {restored:?} from heal table \
             (schema already has them, scripts not re-run)"
        ));
    }
    Ok(())
}

fn maintain_existing_db(db_path: &Path) -> Result<(), String> {
    if let Ok(conn) = open_db(db_path) {
        if finalize_open(&conn).is_ok() {
            startup_log::write("db: journal_mode=DELETE active");
            return Ok(());
        }
    }

    startup_log::write("db: first pass failed, clearing wal/shm");
    remove_wal_shm(db_path);

    if let Ok(conn) = open_db(db_path) {
        if finalize_open(&conn).is_ok() {
            startup_log::write("db: recovered after wal/shm cleanup");
            return Ok(());
        }
    }

    let backup = backup_corrupt_db(db_path)?;
    startup_log::write(&format!(
        "db: corrupt database moved to {}",
        backup.display()
    ));
    startup_log::write("db: a fresh database will be created on next open");
    Ok(())
}

/// 退出 / 关机前刷盘（尽量缩短异常关机时的数据窗口）。
pub fn checkpoint_on_exit() {
    let Some(dir) = startup_log::log_dir() else {
        return;
    };
    let db_path = dir.join("workhub.db");
    if !db_path.exists() {
        return;
    }
    if let Ok(conn) = open_db(&db_path) {
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA optimize;");
        startup_log::write("db: exit flush ok");
    }
}

/// 供前端在页面卸载前调用（直接关机时 Rust Exit 事件可能来不及跑）。
#[tauri::command]
pub fn db_checkpoint() {
    checkpoint_on_exit();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "workhub-db-test-{tag}-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    /// 造一个看起来像 sqlx 建过的库：`_sqlx_migrations` 里有指定版本记录 + 一张业务表。
    fn seed_db(path: &Path, versions: &[i64]) {
        let conn = open_db(path).expect("open seed db");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS _sqlx_migrations (
               version BIGINT PRIMARY KEY,
               description TEXT NOT NULL,
               installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
               success BOOLEAN NOT NULL,
               checksum BLOB NOT NULL,
               execution_time BIGINT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS memes (id TEXT PRIMARY KEY);",
        )
        .expect("seed schema");
        for v in versions {
            conn.execute(
                "INSERT OR REPLACE INTO _sqlx_migrations
                   (version, description, success, checksum, execution_time)
                 VALUES (?1, 'seed', 1, x'00', 0)",
                rusqlite::params![v],
            )
            .expect("seed migration row");
        }
    }

    fn applied_versions(path: &Path) -> Vec<i64> {
        let conn = open_db(path).expect("open for read");
        let mut stmt = conn
            .prepare("SELECT version FROM _sqlx_migrations ORDER BY version")
            .expect("prepare");
        let rows = stmt
            .query_map([], |row| row.get::<_, i64>(0))
            .expect("query versions");
        rows.filter_map(|row| row.ok()).collect()
    }

    fn heal_versions(path: &Path) -> Vec<i64> {
        let conn = open_db(path).expect("open for heal table");
        let exists: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                rusqlite::params![HEAL_TABLE],
                |row| row.get(0),
            )
            .expect("scan heal table");
        if exists == 0 {
            return Vec::new();
        }
        let mut stmt = conn
            .prepare(&format!("SELECT version FROM {HEAL_TABLE} ORDER BY version"))
            .expect("prepare heal versions");
        let rows = stmt
            .query_map([], |row| row.get::<_, i64>(0))
            .expect("query heal versions");
        rows.filter_map(|row| row.ok()).collect()
    }

    fn checksum_of(path: &Path, version: i64) -> Vec<u8> {
        let conn = open_db(path).expect("open for checksum");
        conn.query_row(
            "SELECT checksum FROM _sqlx_migrations WHERE version = ?1",
            rusqlite::params![version],
            |row| row.get::<_, Vec<u8>>(0),
        )
        .expect("checksum row")
    }

    fn premigrate_backups(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .expect("read temp dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.starts_with("workhub.premigrate."))
            .collect()
    }

    #[test]
    fn reconcile_moves_newer_records_aside_and_restores_them_later() {
        let dir = temp_dir("heal");
        let db = dir.join("workhub.db");
        seed_db(&db, &[15, 16]);
        // 给 v16 一个非平凡 checksum，验证搬走再写回是逐字节原样搬运
        {
            let conn = open_db(&db).expect("open for checksum seed");
            conn.execute(
                "UPDATE _sqlx_migrations SET checksum = x'A1B2C3D4' WHERE version = 16",
                [],
            )
            .expect("seed checksum");
            conn.execute("INSERT INTO memes (id) VALUES ('kept')", [])
                .expect("insert meme");
        }

        // 旧构建（只认识到 v15）打开被 v16 升级过的库 ⇒ v16 记录被挪进侧表
        reconcile_migrations(&db, &[15]).expect("reconcile older build");
        assert_eq!(applied_versions(&db), vec![15]);
        assert_eq!(heal_versions(&db), vec![16]);

        // 表和数据原样保留
        {
            let conn = open_db(&db).expect("open for count");
            let kept: i64 = conn
                .query_row("SELECT count(*) FROM memes", [], |row| row.get(0))
                .expect("count memes");
            assert_eq!(kept, 1, "reconcile must not drop data");
        }
        assert_eq!(premigrate_backups(&dir).len(), 1, "backup before moving");

        // 旧构建再启动一次：无事发生，不会重复备份
        reconcile_migrations(&db, &[15]).expect("reconcile older build again");
        assert_eq!(premigrate_backups(&dir).len(), 1, "no second backup");
        assert_eq!(heal_versions(&db), vec![16]);

        // 更新构建（认识到 v16）启动 ⇒ 记录从侧表写回，checksum 一模一样，脚本不会重跑
        reconcile_migrations(&db, &[15, 16]).expect("reconcile newer build");
        assert_eq!(applied_versions(&db), vec![15, 16]);
        assert_eq!(checksum_of(&db, 16), vec![0xA1, 0xB2, 0xC3, 0xD4]);
        assert!(heal_versions(&db).is_empty(), "heal row consumed");
        assert_eq!(premigrate_backups(&dir).len(), 1, "no backup when restoring");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconcile_is_noop_without_sqlx_table_or_newer_rows() {
        let dir = temp_dir("noop");
        let db = dir.join("workhub.db");

        // 空库（连 _sqlx_migrations 都没有）：直接放行，不建任何表
        reconcile_migrations(&db, &[15, 16]).expect("reconcile empty db");
        assert!(premigrate_backups(&dir).is_empty(), "no backup on empty db");
        assert!(heal_versions(&db).is_empty(), "no heal table on empty db");

        // 全部都是认识的老版本 ⇒ 不动，也不备份
        seed_db(&db, &[15]);
        reconcile_migrations(&db, &[15, 16]).expect("reconcile all known");
        assert_eq!(applied_versions(&db), vec![15]);
        assert!(premigrate_backups(&dir).is_empty(), "no backup when aligned");
        assert!(heal_versions(&db).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
