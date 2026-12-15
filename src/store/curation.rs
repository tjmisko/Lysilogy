//! The reader's curation of works: named, coloured tags and a mark that pins, downplays
//! or hides a work in graph views.

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use super::{Error, Record, Result, Store};
use crate::model::{TagColor, TagId, Timestamp, WorkId, WorkMark};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tag {
    pub id: TagId,
    pub name: String,
    pub color: TagColor,
    pub work_count: u32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MarkState {
    pub mark: WorkMark,
    pub note: Option<String>,
    pub updated_at: Timestamp,
}

const TAG_SELECT: &str = "SELECT t.id, t.name, t.color, (SELECT COUNT(*) FROM work_tag wt WHERE wt.tag_id = t.id), \
     t.created_at, t.updated_at FROM tag t";

fn tag(row: &rusqlite::Row) -> rusqlite::Result<Tag> {
    Ok(Tag {
        id: row.get(0)?,
        name: row.get(1)?,
        color: row.get(2)?,
        work_count: row.get(3)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
    })
}

fn tags_where(db: &Connection, condition: &str, params: impl rusqlite::Params) -> Result<Vec<Tag>> {
    let mut statement =
        db.prepare_cached(&format!("{TAG_SELECT} WHERE {condition} ORDER BY t.name COLLATE NOCASE"))?;
    let rows = statement.query_map(params, tag)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A work's mark, if it has one.
pub(super) fn work_mark(db: &Connection, work: WorkId) -> Result<Option<MarkState>> {
    let mark = db
        .prepare_cached("SELECT mark, note, updated_at FROM work_mark WHERE work_id = ?1")?
        .query_row([work], |row| {
            Ok(MarkState { mark: row.get(0)?, note: row.get(1)?, updated_at: row.get(2)? })
        })
        .optional()?;
    Ok(mark)
}

/// The IDs of a work's tags.
pub(super) fn work_tag_ids(db: &Connection, work: WorkId) -> Result<Vec<TagId>> {
    let mut statement =
        db.prepare_cached("SELECT tag_id FROM work_tag WHERE work_id = ?1 ORDER BY tag_id")?;
    let rows = statement.query_map([work], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl Store {
    pub fn tags(&self) -> Result<Vec<Tag>> {
        tags_where(&self.db, "TRUE", [])
    }

    pub fn tag(&self, id: TagId) -> Result<Tag> {
        tags_where(&self.db, "t.id = ?1", [id])?
            .pop()
            .ok_or(Error::NotFound { record: Record::Tag, id: id.0 })
    }

    pub fn create_tag(&mut self, name: &str, color: TagColor) -> Result<Tag> {
        let name = self.free_tag_name(name, None)?;
        let now = Timestamp::now();
        self.db.execute(
            "INSERT INTO tag (name, color, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
            params![name, color, now],
        )?;
        self.tag(TagId(self.db.last_insert_rowid()))
    }

    pub fn update_tag(&mut self, id: TagId, name: Option<&str>, color: Option<TagColor>) -> Result<Tag> {
        self.tag(id)?;
        if let Some(name) = name {
            let name = self.free_tag_name(name, Some(id))?;
            self.db.execute("UPDATE tag SET name = ?2 WHERE id = ?1", params![id, name])?;
        }
        if let Some(color) = color {
            self.db.execute("UPDATE tag SET color = ?2 WHERE id = ?1", params![id, color])?;
        }
        self.db.execute("UPDATE tag SET updated_at = ?2 WHERE id = ?1", params![id, Timestamp::now()])?;
        self.tag(id)
    }

    /// `name` trimmed, if it is not empty and no other tag has it, ignoring case.
    fn free_tag_name(&self, name: &str, other_than: Option<TagId>) -> Result<String> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::EmptyName);
        }
        let taken: bool = self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM tag WHERE name = ?1 AND id IS NOT ?2)",
            params![name, other_than],
            |row| row.get(0),
        )?;
        if taken {
            return Err(Error::TagNameTaken(name.to_owned()));
        }
        Ok(name.to_owned())
    }

    pub fn delete_tag(&mut self, id: TagId) -> Result<()> {
        if self.db.execute("DELETE FROM tag WHERE id = ?1", [id])? == 0 {
            return Err(Error::NotFound { record: Record::Tag, id: id.0 });
        }
        Ok(())
    }

    pub fn work_tags(&self, work: WorkId) -> Result<Vec<Tag>> {
        self.work_card(work)?;
        tags_where(&self.db, "t.id IN (SELECT tag_id FROM work_tag WHERE work_id = ?1)", [work])
    }

    /// Tags a work; tagging it again changes nothing.
    pub fn tag_work(&mut self, work: WorkId, id: TagId) -> Result<()> {
        self.work_card(work)?;
        self.tag(id)?;
        self.db.execute(
            "INSERT INTO work_tag (work_id, tag_id) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
            params![work, id],
        )?;
        Ok(())
    }

    /// Removes a tag from a work; removing one it does not have changes nothing.
    pub fn untag_work(&mut self, work: WorkId, id: TagId) -> Result<()> {
        self.work_card(work)?;
        self.tag(id)?;
        self.db.execute("DELETE FROM work_tag WHERE work_id = ?1 AND tag_id = ?2", params![work, id])?;
        Ok(())
    }

    pub fn work_mark(&self, work: WorkId) -> Result<Option<MarkState>> {
        self.work_card(work)?;
        work_mark(&self.db, work)
    }

    pub fn set_work_mark(&mut self, work: WorkId, mark: WorkMark, note: Option<&str>) -> Result<MarkState> {
        self.work_card(work)?;
        let note = note.map(str::trim).filter(|note| !note.is_empty());
        let state = MarkState { mark, note: note.map(str::to_owned), updated_at: Timestamp::now() };
        self.db.execute(
            "INSERT INTO work_mark (work_id, mark, note, updated_at) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT (work_id) DO UPDATE SET mark = excluded.mark, note = excluded.note, \
             updated_at = excluded.updated_at",
            params![work, state.mark, state.note, state.updated_at],
        )?;
        Ok(state)
    }

    pub fn clear_work_mark(&mut self, work: WorkId) -> Result<()> {
        self.work_card(work)?;
        self.db.execute("DELETE FROM work_mark WHERE work_id = ?1", [work])?;
        Ok(())
    }
}
