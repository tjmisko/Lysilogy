//! The reader's layer: page words, highlights on passages, reading state, note paths and
//! history events.

use std::collections::HashMap;

use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

use super::browse::{CopyCard, ReadingState, reading_state};
use super::copy::page_text;
use super::{Error, Record, Result, Search, Store};
use crate::model::{
    CopyId, EventId, EventKind, HighlightId, HighlightKind, HighlightOrigin, ListId, NotePath, PageNumber,
    PassageId, ReadingStatus, Rect, SessionId, Term, Timestamp, WordIndex, WorkId,
};

/// A page's words with their copy-wide positions: word `n` of `text` is word
/// `first_word + n` of the copy, and `boxes[n]` is its rectangle as
/// `[x_min, y_min, x_max, y_max]` in points from the top left.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PageWords {
    pub number: PageNumber,
    pub width: f32,
    pub height: f32,
    pub first_word: WordIndex,
    pub text: String,
    pub boxes: Vec<[f32; 4]>,
}

/// A located run of words on one page of a copy. `end_word` is included.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Passage {
    pub id: PassageId,
    pub copy: CopyId,
    pub page: PageNumber,
    pub start_word: WordIndex,
    pub end_word: WordIndex,
    pub text: String,
    /// One rectangle per line the passage covers.
    pub rects: Vec<[f32; 4]>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Highlight {
    pub id: HighlightId,
    pub origin: HighlightOrigin,
    pub kind: HighlightKind,
    pub note: String,
    pub created_at: Timestamp,
    pub passage: Passage,
}

/// A highlight over the copy's words `start_word` through `end_word`, on one page.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewHighlight {
    pub start_word: WordIndex,
    pub end_word: WordIndex,
    #[serde(default = "note_kind")]
    pub kind: HighlightKind,
    #[serde(default)]
    pub note: String,
}

const fn note_kind() -> HighlightKind {
    HighlightKind::Note
}

/// One reader action as the browser reports it. A work, copy or list that no longer
/// exists is recorded as absent, so one stale ID does not lose a batch.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewEvent {
    pub at: Timestamp,
    pub session: SessionId,
    /// The browser's count of events in this session; a repeat is recorded once.
    pub client_seq: u32,
    pub kind: EventKind,
    pub work: Option<WorkId>,
    pub copy: Option<CopyId>,
    pub list: Option<ListId>,
    pub page: Option<PageNumber>,
    pub dwell_ms: Option<u32>,
    pub payload: Option<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct EventsRecorded {
    pub accepted: u32,
    pub duplicates: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Event {
    pub id: EventId,
    pub at: Timestamp,
    pub session: SessionId,
    pub client_seq: u32,
    pub kind: EventKind,
    pub work: Option<WorkId>,
    pub work_title: Option<String>,
    pub copy: Option<CopyId>,
    pub list: Option<ListId>,
    pub page: Option<PageNumber>,
    pub dwell_ms: Option<u32>,
    pub payload: Option<serde_json::Value>,
}

/// One reading session's events, newest first.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Session {
    pub session: SessionId,
    pub started_at: Timestamp,
    pub ended_at: Timestamp,
    pub events: Vec<Event>,
}

/// History newest first, grouped by session. `next_before` with `next_before_event`
/// continues it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Timeline {
    pub sessions: Vec<Session>,
    pub next_before: Option<Timestamp>,
    pub next_before_event: Option<EventId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HistoryQuery {
    /// Only events before this time, or at it with a lower ID than `before_event`.
    pub before: Option<Timestamp>,
    pub before_event: Option<EventId>,
    /// Only these kinds; all kinds when empty.
    pub kinds: Vec<EventKind>,
    /// Terms matched against the work's title and the event's payload.
    pub search: Search,
    pub limit: u32,
}

/// A work the reader looked at in a graph view, and how often.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InspectedWork {
    pub work: WorkId,
    pub title: String,
    pub inspections: u32,
    pub last_inspected: Timestamp,
}

/// The newest page a reader reached in a copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Position {
    pub copy: CopyId,
    pub page: PageNumber,
    pub at: Timestamp,
}

/// How a reader has spent time with a work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkHistory {
    pub work: WorkId,
    pub first_seen: Option<Timestamp>,
    pub last_seen: Option<Timestamp>,
    pub opens: u32,
    pub dwell_ms: u64,
    pub position: Option<Position>,
}

const HIGHLIGHT_SELECT: &str = "SELECT h.id, h.origin, h.kind, h.note, h.created_at, p.id, p.copy_id, p.page, \
     p.start_word, p.end_word, p.text, p.rects FROM highlight h JOIN passage p ON p.id = h.passage_id";

fn highlight(row: &rusqlite::Row) -> rusqlite::Result<Highlight> {
    let rects: Option<String> = row.get(11)?;
    let rects = match rects {
        Some(json) => serde_json::from_str(&json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(11, rusqlite::types::Type::Text, error.into())
        })?,
        None => Vec::new(),
    };
    Ok(Highlight {
        id: row.get(0)?,
        origin: row.get(1)?,
        kind: row.get(2)?,
        note: row.get(3)?,
        created_at: row.get(4)?,
        passage: Passage {
            id: row.get(5)?,
            copy: row.get(6)?,
            page: row.get(7)?,
            start_word: row.get(8)?,
            end_word: row.get(9)?,
            text: row.get(10)?,
            rects,
        },
    })
}

fn event(row: &rusqlite::Row) -> rusqlite::Result<Event> {
    let payload: Option<String> = row.get(11)?;
    Ok(Event {
        id: row.get(0)?,
        at: row.get(1)?,
        session: row.get(2)?,
        client_seq: row.get(3)?,
        kind: row.get(4)?,
        work: row.get(5)?,
        work_title: row.get(6)?,
        copy: row.get(7)?,
        list: row.get(8)?,
        page: row.get(9)?,
        dwell_ms: row.get(10)?,
        payload: payload.and_then(|json| serde_json::from_str(&json).ok()),
    })
}

/// Byte ranges of the whitespace-separated words of `text`.
fn word_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = None;
    for (at, c) in text.char_indices() {
        match (c.is_whitespace(), start) {
            (true, Some(from)) => {
                spans.push((from, at));
                start = None;
            }
            (false, None) => start = Some(at),
            _ => {}
        }
    }
    if let Some(from) = start {
        spans.push((from, text.len()));
    }
    spans
}

/// One rectangle per line: consecutive words whose vertical centres lie within half a
/// line height of each other, each to the right of the last, are joined.
fn line_rects(words: &[Rect]) -> Vec<[f32; 4]> {
    let mut lines: Vec<Rect> = Vec::new();
    for word in words {
        if let Some(line) = lines.last_mut() {
            let centre = |rect: &Rect| f32::midpoint(rect.y_min, rect.y_max);
            let same_line = (centre(line) - centre(word)).abs() <= line.height().max(word.height()) / 2.0
                && word.x_min >= line.x_min;
            if same_line {
                line.x_max = line.x_max.max(word.x_max);
                line.y_min = line.y_min.min(word.y_min);
                line.y_max = line.y_max.max(word.y_max);
                continue;
            }
        }
        lines.push(*word);
    }
    lines.into_iter().map(|rect| [rect.x_min, rect.y_min, rect.x_max, rect.y_max]).collect()
}

/// Words `first_word` through `last_word` of one page, counted from the page's first word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageSpan {
    pub page: PageNumber,
    pub first_word: u32,
    pub last_word: u32,
}

/// Records a passage over `span`, taking its text and rectangles from the page; `None`
/// when the page is not extracted or the span runs past its last word.
pub(super) fn insert_passage(tx: &Transaction, copy: CopyId, span: PageSpan) -> Result<Option<PassageId>> {
    let page = tx
        .query_row(
            "SELECT number, width, height, text, boxes, first_word FROM page WHERE copy_id = ?1 AND number = ?2",
            params![copy, span.page],
            |row| Ok((page_text(row)?, row.get::<_, WordIndex>(5)?)),
        )
        .optional()?;
    let Some((page, first_word)) = page else { return Ok(None) };
    let (start, end) = (span.first_word as usize, span.last_word as usize);
    let spans = word_spans(&page.text);
    if end < start || end >= spans.len().min(page.boxes.len()) {
        return Ok(None);
    }
    let text = &page.text[spans[start].0..spans[end].1];
    let rects = serde_json::to_string(&line_rects(&page.boxes[start..=end]))
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
    tx.execute(
        "INSERT INTO passage (copy_id, page, start_word, end_word, text, rects) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![copy, page.number, first_word.0 + span.first_word, first_word.0 + span.last_word, text, rects],
    )?;
    Ok(Some(PassageId(tx.last_insert_rowid())))
}

impl Store {
    /// The copy's pages from `first` through `last` with their word positions. Pages
    /// past the end are left out.
    pub fn page_words(&self, copy: CopyId, first: PageNumber, last: PageNumber) -> Result<Vec<PageWords>> {
        self.copy_card(copy)?;
        let mut statement = self.db.prepare_cached(
            "SELECT number, width, height, text, boxes, first_word FROM page \
             WHERE copy_id = ?1 AND number BETWEEN ?2 AND ?3 ORDER BY number",
        )?;
        let rows =
            statement.query_map(params![copy, first, last], |row| Ok((page_text(row)?, row.get(5)?)))?;
        let mut pages = Vec::new();
        for row in rows {
            let (page, first_word) = row?;
            pages.push(PageWords {
                number: page.number,
                width: page.width,
                height: page.height,
                first_word,
                text: page.text,
                boxes: page
                    .boxes
                    .iter()
                    .map(|rect| [rect.x_min, rect.y_min, rect.x_max, rect.y_max])
                    .collect(),
            });
        }
        Ok(pages)
    }

    /// A copy's highlights in reading order.
    pub fn highlights(&self, copy: CopyId) -> Result<Vec<Highlight>> {
        self.copy_card(copy)?;
        let mut statement = self.db.prepare_cached(&format!(
            "{HIGHLIGHT_SELECT} WHERE p.copy_id = ?1 ORDER BY p.page, p.start_word, h.id"
        ))?;
        let rows = statement.query_map([copy], highlight)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Highlights the copy's words `start_word` through `end_word`, which must lie on one
    /// extracted page. The passage's text and rectangles come from the page.
    pub fn add_highlight(&mut self, copy: CopyId, new: &NewHighlight) -> Result<Highlight> {
        self.copy_card(copy)?;
        let outside = Error::PassageOutsidePage { copy, start: new.start_word, end: new.end_word };
        if new.end_word < new.start_word {
            return Err(outside);
        }
        let page = self
            .db
            .query_row(
                "SELECT number, first_word FROM page \
                 WHERE copy_id = ?1 AND first_word <= ?2 ORDER BY first_word DESC LIMIT 1",
                params![copy, new.start_word],
                |row| Ok((row.get::<_, PageNumber>(0)?, row.get::<_, WordIndex>(1)?)),
            )
            .optional()?;
        let Some((number, first_word)) = page else { return Err(outside) };
        let span = PageSpan {
            page: number,
            first_word: new.start_word.0 - first_word.0,
            last_word: new.end_word.0 - first_word.0,
        };
        let tx = self.db.transaction()?;
        let Some(passage) = insert_passage(&tx, copy, span)? else { return Err(outside) };
        tx.execute(
            "INSERT INTO highlight (passage_id, origin, kind, note, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![passage, HighlightOrigin::User, new.kind, new.note, Timestamp::now()],
        )?;
        let id = HighlightId(tx.last_insert_rowid());
        tx.commit()?;
        self.highlight(id)
    }

    pub fn highlight(&self, id: HighlightId) -> Result<Highlight> {
        self.db
            .query_row(&format!("{HIGHLIGHT_SELECT} WHERE h.id = ?1"), [id], highlight)
            .optional()?
            .ok_or(Error::NotFound { record: Record::Highlight, id: id.0 })
    }

    /// Deletes a highlight, and its passage when nothing else anchors to it.
    pub fn delete_highlight(&mut self, id: HighlightId) -> Result<()> {
        let tx = self.db.transaction()?;
        let passage: Option<PassageId> = tx
            .query_row("SELECT passage_id FROM highlight WHERE id = ?1", [id], |row| row.get(0))
            .optional()?;
        let passage = passage.ok_or(Error::NotFound { record: Record::Highlight, id: id.0 })?;
        tx.execute("DELETE FROM highlight WHERE id = ?1", [id])?;
        tx.execute(
            "DELETE FROM passage WHERE id = ?1 \
             AND NOT EXISTS (SELECT 1 FROM highlight WHERE passage_id = ?1) \
             AND NOT EXISTS (SELECT 1 FROM citation_mention WHERE passage_id = ?1) \
             AND NOT EXISTS (SELECT 1 FROM assertion WHERE passage_id = ?1) \
             AND NOT EXISTS (SELECT 1 FROM section WHERE start_passage_id = ?1 OR end_passage_id = ?1)",
            [passage],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_reading_status(&mut self, work: WorkId, status: ReadingStatus) -> Result<ReadingState> {
        self.work_card(work)?;
        let now = Timestamp::now();
        self.db.execute(
            "INSERT INTO reading_state (work_id, status, updated_at) VALUES (?1, ?2, ?3) \
             ON CONFLICT (work_id) DO UPDATE SET status = excluded.status, updated_at = excluded.updated_at",
            params![work, status, now],
        )?;
        Ok(ReadingState { status, updated_at: now })
    }

    pub fn reading_state(&self, work: WorkId) -> Result<Option<ReadingState>> {
        reading_state(&self.db, work)
    }

    /// A copy and its note file: the one recorded for its work; otherwise the file's own
    /// name with `.md`, unless another work holds that name, when the copy's ID is added.
    pub fn copy_note(&self, copy: CopyId) -> Result<(CopyCard, NotePath)> {
        let card = self.copy_card(copy)?;
        if let Some(work) = card.work {
            let recorded: Option<NotePath> = self
                .db
                .query_row("SELECT path FROM note WHERE work_id = ?1", [work], |row| row.get(0))
                .optional()?;
            if let Some(recorded) = recorded {
                return Ok((card, recorded));
            }
        }
        let named = NotePath::for_file(&card.path);
        let held: bool =
            self.db.query_row("SELECT EXISTS (SELECT 1 FROM note WHERE path = ?1)", [&named], |row| {
                row.get(0)
            })?;
        let path = if held { NotePath::for_copy(&card.path, copy) } else { named };
        Ok((card, path))
    }

    /// As `copy_note`, and records the note for the copy's work if it has none, so the
    /// note stays with the work when its file moves or another copy arrives.
    pub fn claim_copy_note(&mut self, copy: CopyId) -> Result<(CopyCard, NotePath)> {
        let (card, path) = self.copy_note(copy)?;
        if let Some(work) = card.work {
            self.db.execute(
                "INSERT INTO note (work_id, path) VALUES (?1, ?2) ON CONFLICT (work_id) DO NOTHING",
                params![work, path],
            )?;
        }
        Ok((card, path))
    }

    /// Records events in one transaction; an event whose session and sequence number
    /// were already recorded is counted as a duplicate. An event that names a copy but
    /// no existing work is recorded under the copy's work.
    pub fn record_events(&mut self, events: &[NewEvent]) -> Result<EventsRecorded> {
        let tx = self.db.transaction()?;
        let mut recorded = EventsRecorded { accepted: 0, duplicates: 0 };
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO event (at, session, client_seq, kind, work_id, copy_id, list_id, page, dwell_ms, payload) \
                 VALUES (?1, ?2, ?3, ?4, COALESCE((SELECT id FROM work WHERE id = ?5), \
                 (SELECT work_id FROM copy WHERE id = ?6)), (SELECT id FROM copy WHERE id = ?6), \
                 (SELECT id FROM list WHERE id = ?7), ?8, ?9, ?10) ON CONFLICT (session, client_seq) DO NOTHING",
            )?;
            for event in events {
                let payload = event
                    .payload
                    .as_ref()
                    .map(|payload| serde_json::Value::Object(payload.clone()).to_string());
                let inserted = insert.execute(params![
                    event.at,
                    event.session,
                    event.client_seq,
                    event.kind,
                    event.work,
                    event.copy,
                    event.list,
                    event.page,
                    event.dwell_ms,
                    payload
                ])?;
                if inserted == 0 {
                    recorded.duplicates += 1;
                } else {
                    recorded.accepted += 1;
                }
            }
        }
        tx.commit()?;
        Ok(recorded)
    }

    /// Events newest first, at most `query.limit`, grouped by session in order of each
    /// session's newest event.
    pub fn history(&self, query: &HistoryQuery) -> Result<Timeline> {
        let kinds = if query.kinds.is_empty() {
            "TRUE".to_owned()
        } else {
            let terms: Vec<String> = query.kinds.iter().map(|kind| format!("'{}'", kind.as_str())).collect();
            format!("e.kind IN ({})", terms.join(", "))
        };
        let search = query
            .search
            .sql(|param| format!("w.title LIKE {param} ESCAPE '\\' OR e.payload LIKE {param} ESCAPE '\\'"));
        let terms = query.search.patterns().len();
        let sql = format!(
            "SELECT e.id, e.at, e.session, e.client_seq, e.kind, e.work_id, w.title, e.copy_id, e.list_id, e.page, \
             e.dwell_ms, e.payload FROM event e LEFT JOIN work w ON w.id = e.work_id \
             WHERE ({kinds}) AND ({search}) \
             AND (?{before} IS NULL OR e.at < ?{before} OR (e.at = ?{before} AND e.id < ?{event})) \
             ORDER BY e.at DESC, e.id DESC LIMIT ?{limit}",
            before = terms + 1,
            event = terms + 2,
            limit = terms + 3,
        );
        let mut values: Vec<rusqlite::types::Value> = query
            .search
            .patterns()
            .iter()
            .map(|pattern| rusqlite::types::Value::Text(pattern.clone()))
            .collect();
        values.push(
            query
                .before
                .map_or(rusqlite::types::Value::Null, |at| rusqlite::types::Value::Text(at.to_string())),
        );
        values.push(query.before_event.map_or(rusqlite::types::Value::Null, |event| event.0.into()));
        values.push(rusqlite::types::Value::Integer(i64::from(query.limit)));
        let mut statement = self.db.prepare(&sql)?;
        let events: Vec<Event> = statement
            .query_map(rusqlite::params_from_iter(values), event)?
            .collect::<rusqlite::Result<_>>()?;
        let next = events.last().filter(|_| events.len() == query.limit as usize).map(|e| (e.at, e.id));
        let mut sessions: Vec<Session> = Vec::new();
        let mut index: HashMap<SessionId, usize> = HashMap::new();
        for event in events {
            let at = event.at;
            let slot = *index.entry(event.session.clone()).or_insert_with(|| {
                sessions.push(Session {
                    session: event.session.clone(),
                    started_at: at,
                    ended_at: at,
                    events: vec![],
                });
                sessions.len() - 1
            });
            let session = &mut sessions[slot];
            session.started_at = session.started_at.min(at);
            session.events.push(event);
        }
        Ok(Timeline {
            sessions,
            next_before: next.map(|(at, _)| at),
            next_before_event: next.map(|(_, event)| event),
        })
    }

    /// Works inspected in graph views, most recently inspected first.
    pub fn inspected_works(&self, limit: u32) -> Result<Vec<InspectedWork>> {
        let mut statement = self.db.prepare_cached(
            "SELECT w.id, w.title, COUNT(*), MAX(e.at) FROM event e JOIN work w ON w.id = e.work_id \
             WHERE e.kind = 'work_inspected' GROUP BY w.id ORDER BY MAX(e.at) DESC, w.id LIMIT ?1",
        )?;
        let rows = statement.query_map([limit], |row| {
            Ok(InspectedWork {
                work: row.get(0)?,
                title: row.get(1)?,
                inspections: row.get(2)?,
                last_inspected: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The newest page reached in a copy.
    pub fn position(&self, copy: CopyId) -> Result<Option<Position>> {
        let position = self
            .db
            .query_row(
                "SELECT page, at FROM event WHERE copy_id = ?1 AND page IS NOT NULL ORDER BY at DESC, id DESC LIMIT 1",
                [copy],
                |row| Ok(Position { copy, page: row.get(0)?, at: row.get(1)? }),
            )
            .optional()?;
        Ok(position)
    }

    pub fn work_history(&self, work: WorkId) -> Result<WorkHistory> {
        self.work_card(work)?;
        let (first_seen, last_seen, opens, dwell_ms) = self.db.query_row(
            "SELECT MIN(at), MAX(at), COUNT(*) FILTER (WHERE kind = 'paper_opened'), COALESCE(SUM(dwell_ms), 0) \
             FROM event WHERE work_id = ?1 OR copy_id IN (SELECT id FROM copy WHERE work_id = ?1)",
            [work],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get::<_, i64>(3)? as u64)),
        )?;
        let position = self
            .db
            .query_row(
                "SELECT copy_id, page, at FROM event WHERE page IS NOT NULL \
                 AND copy_id IN (SELECT id FROM copy WHERE work_id = ?1) ORDER BY at DESC, id DESC LIMIT 1",
                [work],
                |row| Ok(Position { copy: row.get(0)?, page: row.get(1)?, at: row.get(2)? }),
            )
            .optional()?;
        Ok(WorkHistory { work, first_seen, last_seen, opens, dwell_ms, position })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_find_each_word_when_text_has_lines_and_blank_lines() {
        let text = "One two\nthree\n\n  four";
        let words: Vec<&str> = word_spans(text).iter().map(|&(a, b)| &text[a..b]).collect();
        assert_eq!(words, ["One", "two", "three", "four"]);
        assert!(word_spans("").is_empty());
        assert!(word_spans(" \n ").is_empty());
        let unicode = "Gödel’s théorème";
        let words: Vec<&str> = word_spans(unicode).iter().map(|&(a, b)| &unicode[a..b]).collect();
        assert_eq!(words, ["Gödel’s", "théorème"]);
    }

    #[test]
    fn should_join_words_into_one_rect_per_line_when_they_share_a_line() {
        let word = |x_min: f32, y_min: f32| Rect { x_min, y_min, x_max: x_min + 10.0, y_max: y_min + 10.0 };
        let rects = line_rects(&[
            word(0.0, 0.0),
            word(12.0, 1.0),
            word(30.0, 0.0),
            word(0.0, 14.0),
            word(12.0, 14.0),
        ]);
        assert_eq!(rects, [[0.0, 0.0, 40.0, 11.0], [0.0, 14.0, 22.0, 24.0]]);
        assert!(line_rects(&[]).is_empty());
    }

    #[test]
    fn should_start_a_new_rect_when_the_next_word_is_left_of_the_line() {
        let word = |x_min: f32| Rect { x_min, y_min: 0.0, x_max: x_min + 5.0, y_max: 10.0 };
        assert_eq!(line_rects(&[word(50.0), word(10.0)]).len(), 2, "a column break on the same baseline");
    }
}
