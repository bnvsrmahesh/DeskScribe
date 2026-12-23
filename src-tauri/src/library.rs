use crate::policy::notice;
use crate::timeline::header;
use anyhow::{Result, ensure};
use chrono::{DateTime, FixedOffset};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

pub struct Library {
    pub home: PathBuf,
    pub db: Mutex<Connection>,
}

pub(crate) struct JobChunk {
    pub done: u64,
    pub digest: Vec<u8>,
    pub content: String,
}

pub fn has_speech_text(lines: &Value) -> bool {
    lines.as_array().is_some_and(|arr| {
        arr.iter()
            .any(|item| !item["text"].as_str().unwrap_or("").trim().is_empty())
    })
}

pub fn atomic(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!(
        "{}.partial",
        path.extension().unwrap_or_default().to_string_lossy()
    ));
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, path)?;
    Ok(())
}
pub fn repair(path: &Path) -> Result<u64> {
    let partial = path.join("Audio.wav.partial");
    let dest = path.join("Audio.wav");
    if partial.exists() && !dest.exists() {
        let mut f = OpenOptions::new().read(true).write(true).open(&partial)?;
        let mut actual = [0; 44];
        f.read_exact(&mut actual)?;
        let expected = header(0);
        ensure!(
            actual[..4] == expected[..4] && actual[8..40] == expected[8..40],
            "Unrecognized audio format"
        );
        let bytes = f.metadata()?.len().saturating_sub(44) / 4 * 4;
        ensure!(
            bytes > 0 && bytes < u32::MAX as u64 - 36,
            "No complete audio"
        );
        f.set_len(bytes + 44)?;
        f.rewind()?;
        f.write_all(&header(bytes as u32))?;
        f.sync_all()?;
        drop(f);
        fs::rename(partial, &dest)?;
    }
    let mut complete = fs::File::open(dest)?;
    let bytes = complete.metadata()?.len().saturating_sub(44);
    ensure!(bytes > 0 && bytes % 4 == 0 && bytes < u32::MAX as u64 - 36);
    let mut actual = [0; 44];
    complete.read_exact(&mut actual)?;
    ensure!(actual == header(bytes as u32));
    Ok(bytes / 64)
}
pub fn valid_root(path: &Path) -> Result<PathBuf> {
    use std::path::{Component, Prefix};
    // Windows canonicalization prefixes local drives with \\?\. A UNC share also
    // starts with two backslashes, so inspect the drive type rather than the text.
    fn local_drive(path: &Path) -> bool {
        path.is_absolute()
            && matches!(path.components().next(),
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(),Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    }
    ensure!(
        local_drive(path),
        notice("Choose a local folder on this PC.")
    );
    let canonical = path.canonicalize().map_err(|_| {
        notice("Folder unavailable. Reconnect storage or choose a different folder.")
    })?;
    ensure!(canonical.is_dir(), notice("Choose an existing directory."));
    ensure!(
        canonical.parent().is_some()
            && !canonical
                .ancestors()
                .any(|p| p.join(".git").exists() || p.join("src-tauri/Cargo.toml").exists()),
        notice("Choose a folder outside source control and the drive root.")
    );
    ensure!(
        !canonical
            .to_string_lossy()
            .to_lowercase()
            .contains("onedrive")
            && local_drive(&canonical),
        notice("Choose a local folder outside OneDrive and network shares.")
    );
    Ok(canonical)
}

impl Library {
    fn connection(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.db
            .lock()
            .map_err(|_| notice("The meeting library is unavailable. Restart the app to recover."))
    }
    pub fn recording_folder(&self) -> Result<PathBuf> {
        let root = self.root();
        valid_root(&root)?;
        Ok(root)
    }
    pub fn change_root(&self, path: &Path) -> Result<Value> {
        valid_root(path)?;
        let mut settings = self.settings();
        ensure!(settings.is_object());
        settings["root"] = json!(path);
        atomic(
            &self.home.join("Settings/preferences.json"),
            &serde_json::to_vec(&settings)?,
        )?;
        Ok(settings)
    }
    pub fn interrupt_recording(&self, id: i64) -> Result<()> {
        self.connection()?.execute("UPDATE meetings SET state='interrupted',progress=0,warning='Recording interrupted. Check storage and reopen the app to recover any audio.' WHERE id=? AND state='recording'",[id])?;
        Ok(())
    }
    pub fn fail_job(&self, id: i64, reason: &str) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        ensure!(
            tx.execute(
                "UPDATE meetings SET state='failed' WHERE id=? AND state='working'",
                [id]
            )? == 1
        );
        tx.execute(
            "INSERT OR REPLACE INTO job_failures(meeting,reason) VALUES(?,?)",
            params![id, reason],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn open(home: PathBuf) -> Result<Self> {
        for sub in [
            "Recordings",
            "Database",
            "Logs",
            "Settings",
            "Models",
            "Temp",
        ] {
            fs::create_dir_all(home.join(sub))?;
        }
        let db = Connection::open(home.join("Database/library.sqlite"))?;
        db.execute_batch("PRAGMA journal_mode=WAL;PRAGMA synchronous=FULL;PRAGMA foreign_keys=ON;
 CREATE TABLE IF NOT EXISTS meetings(id INTEGER PRIMARY KEY AUTOINCREMENT,root TEXT NOT NULL,folder TEXT NOT NULL,started TEXT NOT NULL,title TEXT NOT NULL DEFAULT '',duration INTEGER DEFAULT 0,state TEXT DEFAULT 'recording',progress INTEGER DEFAULT 0,warning TEXT DEFAULT '',options TEXT NOT NULL DEFAULT '{}',UNIQUE(root,folder));
 CREATE TABLE IF NOT EXISTS versions(id INTEGER PRIMARY KEY,meeting INTEGER REFERENCES meetings(id) ON DELETE CASCADE,content TEXT NOT NULL,edited INTEGER NOT NULL);
 CREATE TABLE IF NOT EXISTS job_failures(meeting INTEGER PRIMARY KEY REFERENCES meetings(id) ON DELETE CASCADE,reason TEXT NOT NULL);
 CREATE TABLE IF NOT EXISTS job_chunks(meeting INTEGER REFERENCES meetings(id) ON DELETE CASCADE,done INTEGER NOT NULL,digest BLOB NOT NULL,content TEXT NOT NULL,PRIMARY KEY(meeting,done));
 CREATE TRIGGER IF NOT EXISTS clear_job_chunks AFTER UPDATE OF state ON meetings WHEN NEW.state IN ('ready','archiving','archived','deleting') BEGIN DELETE FROM job_chunks WHERE meeting=NEW.id; END;
 CREATE TRIGGER IF NOT EXISTS clear_job_error AFTER UPDATE OF state ON meetings WHEN NEW.state!='failed' BEGIN DELETE FROM job_failures WHERE meeting=NEW.id; END;
 CREATE VIRTUAL TABLE IF NOT EXISTS searchable USING fts5(body);")?;
        let has_options: bool = db
            .prepare("PRAGMA table_info(meetings)")?
            .query_map([], |r| r.get::<_, String>(1))?
            .filter_map(Result::ok)
            .any(|col| col == "options");
        if !has_options {
            db.execute(
                "ALTER TABLE meetings ADD COLUMN options TEXT NOT NULL DEFAULT '{}'",
                [],
            )?;
        }
        Ok(Self {
            home,
            db: Mutex::new(db),
        })
    }
    pub fn settings(&self) -> Value {
        fs::read(self.home.join("Settings/preferences.json"))
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or(json!({}))
    }
    pub fn root(&self) -> PathBuf {
        self.settings()["root"]
            .as_str()
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.home.join("Recordings"))
    }
    pub fn reserve(&self, time: DateTime<FixedOffset>) -> Result<i64> {
        let root = self.root();
        let base = valid_root(&root)?;
        let date = time.format("%Y-%m-%d").to_string();
        let day = root.join(&date);
        fs::create_dir_all(&day)?;
        ensure!(day.canonicalize()?.parent() == Some(base.as_path()));
        for n in 1..1000 {
            let mut name = time.format("%H-%M-%S").to_string();
            if n > 1 {
                name.push_str(&format!("-{n:02}"))
            }
            let dir = day.join(&name);
            match fs::create_dir(&dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
            let mut db = self.connection()?;
            let tx = db.transaction()?;
            tx.execute(
                "INSERT INTO meetings(root,folder,started) VALUES(?,?,?)",
                params![
                    root.to_string_lossy(),
                    format!("{date}/{name}"),
                    time.to_rfc3339()
                ],
            )?;
            let id = tx.last_insert_rowid();
            atomic(
                &dir.join("Metadata.json"),
                &serde_json::to_vec_pretty(
                    &json!({"schema":1,"id":id,"started":time,"channels":["Me","Computer audio"],"rate":16000}),
                )?,
            )?;
            tx.commit()?;
            return Ok(id);
        }
        anyhow::bail!("Folder limit")
    }
    pub fn dir(&self, id: i64) -> Result<PathBuf> {
        let (root, folder): (String, String) = self.connection()?.query_row(
            "SELECT root,folder FROM meetings WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let path = PathBuf::from(root);
        let base = valid_root(&path)?;
        ensure!(
            folder.split('/').count() == 2
                && folder
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '/' || c == '-')
        );
        // SQLite stores a portable date/time key. Explorer expects native components.
        let (date, time) = folder
            .split_once('/')
            .ok_or_else(|| notice("Invalid meeting folder."))?;
        ensure!(!date.is_empty() && !time.is_empty());
        let dir = path.join(date).join(time);
        ensure!(dir.canonicalize()?.parent().and_then(Path::parent) == Some(base.as_path()));
        for name in [
            "Audio.wav",
            "Audio.wav.partial",
            "Transcript.json",
            "Transcript.txt",
            "Metadata.json",
            "Transcript.json.partial",
            "Transcript.txt.partial",
            "Metadata.json.partial",
        ] {
            if let Ok(metadata) = dir.join(name).symlink_metadata() {
                ensure!(!metadata.file_type().is_symlink() && metadata.is_file())
            }
        }
        Ok(dir)
    }
    pub fn finish(&self, id: i64, duration: u64, auto: bool) -> Result<()> {
        let file = self.dir(id)?.join("Metadata.json");
        let mut meta: Value = serde_json::from_slice(&fs::read(&file)?)?;
        ensure!(
            meta.is_object() && meta["id"] == id,
            "Invalid meeting metadata"
        );
        meta["durationMs"] = json!(duration);
        atomic(&file, &serde_json::to_vec_pretty(&meta)?)?;
        self.connection()?.execute(
            "UPDATE meetings SET duration=?,state=? WHERE id=?",
            params![
                i64::try_from(duration)?,
                if auto { "queued" } else { "saved" },
                id
            ],
        )?;
        Ok(())
    }
    pub fn warn(&self, id: i64, msg: &str) -> Result<()> {
        self.connection()?
            .execute("UPDATE meetings SET warning=? WHERE id=?", params![msg, id])?;
        Ok(())
    }
    pub fn recover(&self) -> Result<()> {
        let pending = {
            let db = self.connection()?;
            let mut q = db.prepare(
                "SELECT id,state='archiving' FROM meetings WHERE state IN ('deleting','archiving')",
            )?;
            q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (id, audio_only) in pending {
            if self.delete(id, audio_only, false).is_err() {
                self.warn(
                    id,
                    "Removal incomplete. Check storage access and restart to finish.",
                )?;
            }
        }
        let ids = {
            let db = self.connection()?;
            db.execute(
                "UPDATE meetings SET state='queued',
                 progress=CASE WHEN EXISTS(SELECT 1 FROM job_chunks WHERE meeting=meetings.id)
                            THEN progress ELSE 0 END
                 WHERE state='working'",
                [],
            )?;
            let mut q =
                db.prepare("SELECT id FROM meetings WHERE state IN ('recording','interrupted')")?;
            q.query_map([], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for id in ids {
            if self
                .dir(id)
                .and_then(|p| repair(&p))
                .and_then(|ms| self.finish(id, ms, false))
                .is_ok()
            {
                self.warn(
                    id,
                    "Interrupted recording recovered. Review audio before transcription.",
                )?
            } else {
                self.state(id, "interrupted", 0)?;
                self.warn(
                    id,
                    "Interrupted recording. Reconnect storage or check folder.",
                )?;
            }
        }
        Ok(())
    }
    pub fn list(&self, query: &str) -> Result<Vec<Value>> {
        let query = query.trim();
        ensure!(query.len() <= 512);
        let db = self.connection()?;
        let mut q=db.prepare("SELECT id,started,title,duration,state,progress,warning,
            EXISTS(SELECT 1 FROM versions WHERE meeting=meetings.id),
            coalesce((SELECT reason FROM job_failures WHERE meeting=meetings.id),''),
            coalesce((SELECT max(done)/64 FROM job_chunks WHERE meeting=meetings.id),0),
            coalesce((SELECT content FROM versions WHERE meeting=meetings.id ORDER BY id DESC LIMIT 1),''),
            options
            FROM meetings WHERE ?1='' OR instr(lower(title),lower(?1)) OR id IN(SELECT rowid FROM searchable WHERE searchable MATCH ?2) ORDER BY id DESC")?;
        let pattern = format!("\"{}\"", query.replace('"', "\"\""));
        let rows = q.query_map(params![query, pattern], |r| {
            let latest: String = r.get(10)?;
            let has_speech = serde_json::from_str::<Value>(&latest)
                .ok()
                .is_some_and(|v| has_speech_text(&v));
            let opts: Value = serde_json::from_str(&r.get::<_, String>(11)?).unwrap_or(json!({}));
            Ok(json!({
                "id":r.get::<_,i64>(0)?, "started":r.get::<_,String>(1)?,
                "title":r.get::<_,String>(2)?, "duration":r.get::<_,i64>(3)?,
                "state":r.get::<_,String>(4)?, "progress":r.get::<_,i32>(5)?,
                "warning":r.get::<_,String>(6)?, "text":r.get::<_,bool>(7)?,
                "failure":r.get::<_,String>(8)?, "processedMs":r.get::<_,i64>(9)?,
                "hasSpeech": has_speech,
                "disableVocab": opts["disableVocab"] == true
            }))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn rename(&self, id: i64, title: &str) -> Result<()> {
        ensure!(title.len() < 512);
        self.connection()?.execute(
            "UPDATE meetings SET title=? WHERE id=?",
            params![title.trim(), id],
        )?;
        Ok(())
    }
    pub fn state(&self, id: i64, state: &str, progress: u64) -> Result<()> {
        self.connection()?.execute(
            "UPDATE meetings SET state=?,progress=? WHERE id=?",
            params![state, i64::try_from(progress)?, id],
        )?;
        Ok(())
    }
    pub fn job_options(&self, id: i64) -> Result<Value> {
        let raw: String = self.connection()?.query_row(
            "SELECT options FROM meetings WHERE id=?",
            [id],
            |r| r.get(0),
        )?;
        Ok(serde_json::from_str(&raw).unwrap_or(json!({})))
    }
    pub fn set_disable_vocab(&self, id: i64, disable: bool) -> Result<()> {
        let mut opts = self.job_options(id)?;
        if !opts.is_object() {
            opts = json!({});
        }
        opts["disableVocab"] = json!(disable);
        self.connection()?.execute(
            "UPDATE meetings SET options=? WHERE id=?",
            params![serde_json::to_string(&opts)?, id],
        )?;
        Ok(())
    }
    pub fn enqueue(&self, id: i64) -> Result<()> {
        self.enqueue_with_options(id, None)
    }
    pub fn enqueue_with_options(&self, id: i64, disable_vocab: Option<bool>) -> Result<()> {
        ensure!(self.dir(id)?.join("Audio.wav").is_file());
        if let Some(disable) = disable_vocab {
            self.set_disable_vocab(id, disable)?;
        }
        ensure!(self.connection()?.execute("UPDATE meetings SET state='queued',progress=CASE WHEN state='failed' THEN progress ELSE 0 END WHERE id=? AND state IN ('saved','ready','failed')",[id])?==1);
        Ok(())
    }
    pub fn claim(&self) -> Result<Option<i64>> {
        use rusqlite::OptionalExtension;
        Ok(self.connection()?.query_row("UPDATE meetings SET state='working' WHERE id=(SELECT id FROM meetings WHERE state='queued' ORDER BY id LIMIT 1) RETURNING id",[],|r|r.get(0)).optional()?)
    }
    pub(crate) fn requeue(&self, id: i64) -> Result<()> {
        ensure!(
            self.connection()?.execute(
                "UPDATE meetings SET state='queued' WHERE id=? AND state='working'",
                [id]
            )? == 1
        );
        Ok(())
    }
    pub(crate) fn chunks(&self, id: i64) -> Result<Vec<JobChunk>> {
        let db = self.connection()?;
        let mut query =
            db.prepare("SELECT done,digest,content FROM job_chunks WHERE meeting=? ORDER BY done")?;
        let rows = query.query_map([id], |row| {
            Ok(JobChunk {
                done: u64::from(row.get::<_, u32>(0)?),
                digest: row.get(1)?,
                content: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub(crate) fn checkpoint(&self, id: i64, len: u64, chunk: Option<JobChunk>) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let done = if let Some(chunk) = chunk {
            tx.execute(
                "INSERT INTO job_chunks(meeting,done,digest,content) VALUES(?,?,?,?)",
                params![id, i64::try_from(chunk.done)?, chunk.digest, chunk.content],
            )?;
            chunk.done
        } else {
            tx.execute("DELETE FROM job_chunks WHERE meeting=?", [id])?;
            0
        };
        ensure!(
            tx.execute(
                "UPDATE meetings SET progress=? WHERE id=? AND state='working'",
                params![i64::try_from(100 * done / len)?, id]
            )? == 1
        );
        tx.commit()?;
        Ok(())
    }
    pub fn segments(&self, id: i64, original: bool) -> Result<Value> {
        let sql = if original {
            "SELECT content FROM versions WHERE meeting=? ORDER BY id LIMIT 1"
        } else {
            "SELECT content FROM versions WHERE meeting=? ORDER BY id DESC LIMIT 1"
        };
        let text: String = self.connection()?.query_row(sql, [id], |r| r.get(0))?;
        Ok(serde_json::from_str(&text)?)
    }
    pub fn publish(&self, id: i64, lines: &Value, edited: bool) -> Result<()> {
        let dir = self.dir(id)?;
        let text = render(lines, false)?;
        let raw = serde_json::to_string_pretty(lines)?;
        ensure!(raw.len() < 32_000_000);
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        if edited {
            ensure!(tx.query_row(
                "SELECT state IN ('ready','failed','archived') FROM meetings WHERE id=?",
                [id],
                |r| r.get::<_, bool>(0)
            )?);
        }
        tx.execute(
            "INSERT INTO versions(meeting,content,edited) VALUES(?,?,?)",
            params![id, raw, edited],
        )?;
        tx.execute("DELETE FROM searchable WHERE rowid=?", [id])?;
        tx.execute(
            "INSERT INTO searchable(rowid,body) VALUES(?,?)",
            params![id, text],
        )?;
        tx.execute(
            "UPDATE meetings SET state=CASE WHEN state='archived' THEN 'archived' ELSE 'ready' END,progress=100 WHERE id=?",
            [id],
        )?;
        atomic(&dir.join("Transcript.json"), raw.as_bytes())?;
        atomic(&dir.join("Transcript.txt"), text.as_bytes())?;
        tx.commit()?;
        Ok(())
    }
    pub fn delete(&self, id: i64, audio_only: bool, discard: bool) -> Result<()> {
        let dir = self.dir(id)?;
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let state: String =
            tx.query_row("SELECT state FROM meetings WHERE id=?", [id], |r| r.get(0))?;
        ensure!(state != "working" && (state != "recording" || discard));
        let manifest = dir.join("Metadata.json");
        let owned = manifest.try_exists()?;
        if owned {
            let meta: Value = serde_json::from_slice(&fs::read(&manifest)?)?;
            ensure!(meta["id"] == id);
        } else {
            // The manifest is always the final file removed. Never touch new files without it.
            ensure!(state == "deleting" && !audio_only);
        }
        if audio_only {
            ensure!(state == "ready" || state == "archiving");
            tx.execute("UPDATE meetings SET state='archiving' WHERE id=?", [id])?;
            tx.commit()?;
            let wav = dir.join("Audio.wav");
            if wav.try_exists()? {
                fs::remove_file(wav)?;
            }
            db.execute("UPDATE meetings SET state='archived' WHERE id=?", [id])?;
        } else {
            // Commit the user's deletion request before any irreversible filesystem change.
            tx.execute(
                "UPDATE meetings SET state='deleting',title='' WHERE id=?",
                [id],
            )?;
            tx.execute("DELETE FROM searchable WHERE rowid=?", [id])?;
            tx.execute("DELETE FROM versions WHERE meeting=?", [id])?;
            tx.commit()?;
            if owned {
                for name in [
                    "Audio.wav",
                    "Audio.wav.partial",
                    "Transcript.txt",
                    "Transcript.json",
                    "Transcript.txt.partial",
                    "Transcript.json.partial",
                    "Metadata.json.partial",
                    "Metadata.json",
                ] {
                    let p = dir.join(name);
                    if p.try_exists()? {
                        fs::remove_file(p)?
                    }
                }
            }
            db.execute("DELETE FROM meetings WHERE id=?", [id])?;
            let _ = fs::remove_dir(dir);
        }
        Ok(())
    }
}
pub fn render(lines: &Value, markdown: bool) -> Result<String> {
    let mut out = String::new();
    for item in lines
        .as_array()
        .ok_or(anyhow::anyhow!("Invalid transcript"))?
    {
        let sec = item["ms"]
            .as_u64()
            .ok_or(anyhow::anyhow!("Invalid timestamp"))?
            / 1000;
        let who = item["speaker"].as_str().unwrap_or("");
        let text = item["text"].as_str().unwrap_or("");
        ensure!(!who.trim().is_empty() && who.len() < 256 && text.len() < 65536);
        let entry = format!(
            "[{:02}:{:02}:{:02}] {who}\n{text}\n\n",
            sec / 3600,
            sec / 60 % 60,
            sec % 60
        );
        if markdown {
            for line in entry.lines() {
                out.push_str("    ");
                out.push_str(line);
                out.push('\n')
            }
        } else {
            out.push_str(&entry)
        }
    }
    Ok(out)
}
