//! Files served as bytes: a copy's PDF with HTTP range requests, which pdf.js uses to
//! load pages on demand, and the built frontend with a fallback to `index.html` for
//! client-side routes.

use std::io::SeekFrom;
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use super::error::ApiError;
use super::{AppState, PathParam};
use crate::model::{CopyFormat, CopyId, LibraryPath};

/// A byte range of a file, both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub first: u64,
    pub last: u64,
}

impl ByteRange {
    #[must_use]
    pub const fn byte_count(self) -> u64 {
        self.last - self.first + 1
    }
}

/// What to send for a `Range` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeRequest {
    /// No usable range: send the whole file with 200.
    Whole,
    /// Send these bytes with 206.
    Part(ByteRange),
    /// The range starts past the end: answer 416.
    Unsatisfiable,
}

/// Digits as a number; a number too large for u64 saturates. `None` unless all digits.
fn digits(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(text.parse().unwrap_or(u64::MAX))
}

/// Reads a `Range` header for a file of `length` bytes. A header that is malformed,
/// names another unit, or asks for several ranges is ignored, as RFC 9110 allows; the
/// whole file is sent.
#[must_use]
pub fn parse_range(header: Option<&str>, length: u64) -> RangeRequest {
    let Some(header) = header else { return RangeRequest::Whole };
    let header = header.trim();
    let Some(unit) = header.get(..6) else { return RangeRequest::Whole };
    if !unit.eq_ignore_ascii_case("bytes=") {
        return RangeRequest::Whole;
    }
    let spec = header[6..].trim();
    if spec.contains(',') {
        return RangeRequest::Whole;
    }
    let Some((first, last)) = spec.split_once('-') else { return RangeRequest::Whole };
    let (first, last) = (first.trim(), last.trim());
    if first.is_empty() {
        // A suffix: the last `count` bytes.
        return match digits(last) {
            None => RangeRequest::Whole,
            Some(0) => RangeRequest::Unsatisfiable,
            Some(_) if length == 0 => RangeRequest::Unsatisfiable,
            Some(count) => {
                RangeRequest::Part(ByteRange { first: length.saturating_sub(count), last: length - 1 })
            }
        };
    }
    let Some(first) = digits(first) else { return RangeRequest::Whole };
    let last = if last.is_empty() {
        u64::MAX
    } else {
        match digits(last) {
            Some(last) if last >= first => last,
            _ => return RangeRequest::Whole,
        }
    };
    if first >= length {
        return RangeRequest::Unsatisfiable;
    }
    RangeRequest::Part(ByteRange { first, last: last.min(length - 1) })
}

/// `relative` below `root`, after resolving symlinks; refused if it resolves outside.
pub async fn contained(root: &Path, relative: &LibraryPath) -> Result<PathBuf, ApiError> {
    let root = tokio::fs::canonicalize(root).await.map_err(|error| ApiError::io(root, error))?;
    let joined = root.join(relative.as_str());
    let resolved = tokio::fs::canonicalize(&joined).await.map_err(|error| ApiError::io(&joined, error))?;
    if !resolved.starts_with(&root) {
        return Err(ApiError::OutsideLibrary(joined));
    }
    Ok(resolved)
}

fn header_value(text: &str) -> Result<HeaderValue, ApiError> {
    HeaderValue::from_str(text)
        .map_err(|_| ApiError::bad_request("invalid_header", "unencodable header value"))
}

/// `GET /api/copies/{copy}/file`: the copy's bytes, whole or one range. The `ETag` is
/// the content hash, so an `If-Range` that names it keeps the range.
pub async fn copy_file(
    State(state): State<AppState>,
    PathParam(copy): PathParam<CopyId>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let source = state.db.read(move |store| store.copy_source(copy)).await?;
    let path = contained(&state.library, &source.path).await?;
    let mut file = tokio::fs::File::open(&path).await.map_err(|error| ApiError::io(&path, error))?;
    let length = file.metadata().await.map_err(|error| ApiError::io(&path, error))?.len();
    let etag = format!("\"{}\"", source.hash);
    let range_header = headers.get(header::RANGE).and_then(|value| value.to_str().ok());
    let if_range = headers.get(header::IF_RANGE).and_then(|value| value.to_str().ok());
    let request = match if_range {
        Some(validator) if validator.trim() != etag => RangeRequest::Whole,
        _ => parse_range(range_header, length),
    };
    let (status, range) = match request {
        RangeRequest::Whole => (StatusCode::OK, None),
        RangeRequest::Part(range) => (StatusCode::PARTIAL_CONTENT, Some(range)),
        RangeRequest::Unsatisfiable => return Err(ApiError::RangeNotSatisfiable { length }),
    };
    let content_type = match source.format {
        CopyFormat::Pdf => "application/pdf",
        CopyFormat::Epub => "application/epub+zip",
    };
    let mut response_headers = HeaderMap::new();
    response_headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response_headers.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("inline"));
    response_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    response_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=3600"));
    response_headers.insert(header::ETAG, header_value(&etag)?);
    let body_length = match range {
        Some(range) => {
            let content_range = format!("bytes {}-{}/{length}", range.first, range.last);
            response_headers.insert(header::CONTENT_RANGE, header_value(&content_range)?);
            file.seek(SeekFrom::Start(range.first)).await.map_err(|error| ApiError::io(&path, error))?;
            range.byte_count()
        }
        None => length,
    };
    response_headers.insert(header::CONTENT_LENGTH, header_value(&body_length.to_string())?);
    let body = Body::from_stream(ReaderStream::new(file.take(body_length)));
    Ok((status, response_headers, body).into_response())
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, extension)| extension) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// The file below the frontend root that a request path names, if the path has only
/// plain parts.
fn asset_path(request: &str) -> Option<&str> {
    let relative = request.trim_start_matches('/');
    let plain = relative.split('/').all(|part| !matches!(part, "" | "." | ".."))
        && !relative.contains(['\\', '\0', ':']);
    plain.then_some(relative)
}

/// Serves the built frontend. A path that is not a file gets `index.html`, so the
/// app's own routes load; an unknown `/api/` path gets a JSON 404 instead.
pub async fn frontend(State(state): State<AppState>, uri: Uri) -> Result<Response, ApiError> {
    let request = uri.path();
    if request == "/api" || request.starts_with("/api/") {
        return Err(ApiError::NoRoute(request.to_owned()));
    }
    let Some(root) = state.web.as_deref() else { return Err(ApiError::NoRoute(request.to_owned())) };
    let asset = match asset_path(request) {
        Some(relative) if tokio::fs::metadata(root.join(relative)).await.is_ok_and(|meta| meta.is_file()) => {
            relative
        }
        _ => "index.html",
    };
    let path = root.join(asset);
    let bytes = tokio::fs::read(&path).await.map_err(|error| ApiError::io(&path, error))?;
    // Vite names built assets by content hash, so they never change.
    let cache = if asset.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
    let headers = [(header::CONTENT_TYPE, content_type(asset)), (header::CACHE_CONTROL, cache)];
    Ok((headers, bytes).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(first: u64, last: u64) -> RangeRequest {
        RangeRequest::Part(ByteRange { first, last })
    }

    #[test]
    fn should_send_the_asked_bytes_when_the_range_is_closed_open_or_a_suffix() {
        assert_eq!(parse_range(Some("bytes=0-99"), 1000), part(0, 99));
        assert_eq!(parse_range(Some("bytes=500-"), 1000), part(500, 999));
        assert_eq!(parse_range(Some("bytes=-100"), 1000), part(900, 999));
        assert_eq!(parse_range(Some("Bytes= 10 - 19 "), 1000), part(10, 19));
        assert_eq!(parse_range(Some("bytes=999-999"), 1000), part(999, 999));
    }

    #[test]
    fn should_clamp_the_end_when_it_runs_past_the_file() {
        assert_eq!(parse_range(Some("bytes=900-5000"), 1000), part(900, 999));
        assert_eq!(parse_range(Some("bytes=-5000"), 1000), part(0, 999));
        assert_eq!(parse_range(Some("bytes=0-99999999999999999999999"), 10), part(0, 9));
    }

    #[test]
    fn should_refuse_with_416_when_the_range_starts_past_the_end() {
        assert_eq!(parse_range(Some("bytes=1000-"), 1000), RangeRequest::Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=1000-2000"), 1000), RangeRequest::Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=-0"), 1000), RangeRequest::Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=0-"), 0), RangeRequest::Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=-5"), 0), RangeRequest::Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=99999999999999999999999-"), 10), RangeRequest::Unsatisfiable);
    }

    #[test]
    fn should_send_the_whole_file_when_the_header_is_absent_malformed_or_multiple() {
        for header in [
            None,
            Some(""),
            Some("bytes"),
            Some("bytes="),
            Some("bytes=-"),
            Some("bytes=abc"),
            Some("bytes=5-1"),
            Some("bytes=+1-2"),
            Some("bytes=-1-2"),
            Some("bytes=0x10-20"),
            Some("bytes=0-1,5-6"),
            Some("items=0-1"),
            Some("byte=0-1"),
            Some("bytes=１-２"),
        ] {
            assert_eq!(parse_range(header, 1000), RangeRequest::Whole, "{header:?}");
        }
    }

    #[tokio::test]
    async fn should_refuse_a_library_path_when_a_symlink_leads_outside_the_library() {
        let library = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.pdf"), b"secret").unwrap();
        std::fs::write(library.path().join("paper.pdf"), b"paper").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret.pdf"), library.path().join("link.pdf"))
            .unwrap();
        std::os::unix::fs::symlink(outside.path(), library.path().join("dir")).unwrap();
        let path = |text: &str| text.parse::<LibraryPath>().unwrap();
        assert!(contained(library.path(), &path("paper.pdf")).await.is_ok());
        for escaping in ["link.pdf", "dir/secret.pdf"] {
            assert!(
                matches!(contained(library.path(), &path(escaping)).await, Err(ApiError::OutsideLibrary(_))),
                "{escaping}"
            );
        }
        assert!(matches!(contained(library.path(), &path("gone.pdf")).await, Err(ApiError::FileMissing(_))));
    }

    #[test]
    fn should_refuse_an_asset_path_when_it_has_dot_parts_or_separators() {
        assert_eq!(asset_path("/assets/index-abc.js"), Some("assets/index-abc.js"));
        for path in ["/", "/../secret", "/assets/../../x", "/a//b", "/./x", "/a\\b", "/c:/x"] {
            assert_eq!(asset_path(path), None, "{path}");
        }
    }
}
