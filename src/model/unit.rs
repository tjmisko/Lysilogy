//! Units: years, pages and word positions.

use std::fmt;
use std::num::NonZeroU32;

use rusqlite::types::{Assign, FromSql, FromSqlError, FromSqlResult, ToSql, ValueRef};
use serde::{Deserialize, Serialize};

/// A calendar year, as OpenAlex and publishers give it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Year(pub i32);

impl fmt::Display for Year {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl ToSql for Year {
    fn to_sql(&self, assign: Assign) -> rusqlite::Result<()> {
        self.0.to_sql(assign)
    }
}

impl FromSql for Year {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        i32::column_result(value).map(Self)
    }
}

/// A page of a copy, counted from 1 as printed by a PDF viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct PageNumber(NonZeroU32);

impl PageNumber {
    pub const FIRST: Self = Self(NonZeroU32::MIN);

    /// The page numbered `number`, or `None` for 0.
    #[must_use]
    pub const fn new(number: u32) -> Option<Self> {
        match NonZeroU32::new(number) {
            Some(number) => Some(Self(number)),
            None => None,
        }
    }

    /// The page at a 0-based index, as Poppler counts pages.
    #[must_use]
    pub const fn from_index(index: u32) -> Self {
        Self(NonZeroU32::MIN.saturating_add(index))
    }

    #[must_use]
    pub const fn get(self) -> u32 {
        self.0.get()
    }

    /// The 0-based index of this page.
    #[must_use]
    pub const fn index(self) -> u32 {
        self.0.get() - 1
    }
}

impl fmt::Display for PageNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl TryFrom<u32> for PageNumber {
    type Error = &'static str;

    fn try_from(number: u32) -> Result<Self, Self::Error> {
        Self::new(number).ok_or("page numbers start at 1")
    }
}

impl From<PageNumber> for u32 {
    fn from(page: PageNumber) -> Self {
        page.get()
    }
}

impl ToSql for PageNumber {
    fn to_sql(&self, assign: Assign) -> rusqlite::Result<()> {
        self.get().to_sql(assign)
    }
}

impl FromSql for PageNumber {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let number = u32::column_result(value)?;
        Self::new(number).ok_or(FromSqlError::OutOfRange(i64::from(number)))
    }
}

/// The 0-based position of a word in a copy's text, counted across all pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WordIndex(pub u32);

impl fmt::Display for WordIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl ToSql for WordIndex {
    fn to_sql(&self, assign: Assign) -> rusqlite::Result<()> {
        self.0.to_sql(assign)
    }
}

impl FromSql for WordIndex {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        u32::column_result(value).map(Self)
    }
}

/// A rectangle on a page in PDF points, with the origin at the top left as Poppler
/// reports it.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Rect {
    pub x_min: f32,
    pub y_min: f32,
    pub x_max: f32,
    pub y_max: f32,
}

impl Rect {
    #[must_use]
    pub fn width(self) -> f32 {
        self.x_max - self.x_min
    }

    #[must_use]
    pub fn height(self) -> f32 {
        self.y_max - self.y_min
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_refuse_page_zero_when_built_or_deserialized() {
        assert_eq!(PageNumber::new(0), None);
        assert_eq!(PageNumber::new(1), Some(PageNumber::FIRST));
        assert!(serde_json::from_str::<PageNumber>("0").is_err());
        assert!(serde_json::from_str::<PageNumber>("-3").is_err());
        assert_eq!(serde_json::from_str::<PageNumber>("7").unwrap().get(), 7);
    }

    #[test]
    fn should_convert_between_index_and_number_when_counting_from_zero() {
        assert_eq!(PageNumber::from_index(0), PageNumber::FIRST);
        assert_eq!(PageNumber::from_index(4).get(), 5);
        assert_eq!(PageNumber::new(5).unwrap().index(), 4);
        assert_eq!(PageNumber::from_index(u32::MAX).get(), u32::MAX, "saturates instead of wrapping");
    }

    #[test]
    fn should_refuse_page_zero_or_negative_when_read_from_sql() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        let read = |sql: &str| db.query_row(sql, [], |row| row.get::<_, PageNumber>(0));
        assert_eq!(read("SELECT 3").unwrap().get(), 3);
        assert!(read("SELECT 0").is_err());
        assert!(read("SELECT -1").is_err());
        assert!(read("SELECT 'one'").is_err());
    }

    #[test]
    fn should_serialize_units_as_bare_numbers() {
        assert_eq!(serde_json::to_string(&Year(2019)).unwrap(), "2019");
        assert_eq!(serde_json::to_string(&PageNumber::FIRST).unwrap(), "1");
        assert_eq!(serde_json::to_string(&WordIndex(0)).unwrap(), "0");
    }
}
