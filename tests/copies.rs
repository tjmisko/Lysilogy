//! Copies in the store: recording hashed files, extracted pages, identification and stats.

use lysilogy::Store;
use lysilogy::model::{ContentHash, CopyFormat, Identification, LibraryPath, PageNumber, Rect, Source};
use lysilogy::store::{CopyChange, FileStamp, NewCopy, NewWork, PageText, PdfInfo, WorkIds};

fn hash(byte: u8) -> ContentHash {
    ContentHash::from_digest([byte; 32])
}

fn path(text: &str) -> LibraryPath {
    text.parse().unwrap()
}

/// No earlier path is still in the library.
fn gone(_: &LibraryPath) -> bool {
    false
}

fn copy(byte: u8, at: &str) -> NewCopy {
    NewCopy {
        hash: hash(byte),
        path: path(at),
        format: CopyFormat::Pdf,
        stamp: FileStamp { size: 10, modified_ns: 1 },
    }
}

fn page(number: u32, text: &str) -> PageText {
    let boxes = text
        .split_whitespace()
        .zip(0u16..)
        .map(|(_, at)| Rect { x_min: f32::from(at), y_min: 1.0, x_max: f32::from(at) + 0.5, y_max: 2.0 })
        .collect();
    PageText {
        number: PageNumber::new(number).unwrap(),
        width: 612.0,
        height: 792.0,
        text: text.into(),
        boxes,
    }
}

#[test]
fn should_keep_the_copy_when_the_same_content_moves_to_another_path() {
    let mut store = Store::open_in_memory().unwrap();
    let (id, change) = store.record_copy(&copy(1, "a.pdf"), gone).unwrap();
    assert_eq!(change, CopyChange::Added);
    let (moved, change) = store.record_copy(&copy(1, "Fetched/a.pdf"), gone).unwrap();
    assert_eq!(moved, id);
    assert_eq!(change, CopyChange::Moved { from: path("a.pdf") });
    let (same, change) = store.record_copy(&copy(1, "Fetched/a.pdf"), gone).unwrap();
    assert_eq!((same, change), (id, CopyChange::Restamped));
    assert_eq!(
        store.copy_at(&path("Fetched/a.pdf")).unwrap(),
        Some((id, Some(FileStamp { size: 10, modified_ns: 1 })))
    );
    assert_eq!(store.copy_at(&path("a.pdf")).unwrap(), None);
}

#[test]
fn should_keep_the_first_path_when_the_same_content_is_at_two_listed_paths() {
    let mut store = Store::open_in_memory().unwrap();
    let (id, _) = store.record_copy(&copy(1, "a.pdf"), gone).unwrap();
    let listed = |at: &LibraryPath| at.as_str() == "a.pdf";
    let (same, change) = store.record_copy(&copy(1, "Fetched/a copy.pdf"), listed).unwrap();
    assert_eq!((same, change), (id, CopyChange::Duplicate { of: path("a.pdf") }));
    assert_eq!(store.copy_at(&path("a.pdf")).unwrap().map(|(id, _)| id), Some(id));
    assert_eq!(store.copy_at(&path("Fetched/a copy.pdf")).unwrap(), None);
}

#[test]
fn should_add_a_second_copy_when_a_file_changes_in_place() {
    let mut store = Store::open_in_memory().unwrap();
    let (first, _) = store.record_copy(&copy(1, "a.pdf"), gone).unwrap();
    let (second, change) = store.record_copy(&copy(2, "a.pdf"), gone).unwrap();
    assert_ne!(first, second);
    assert_eq!(change, CopyChange::Added);
    assert_eq!(
        store.copy_at(&path("a.pdf")).unwrap().map(|(id, _)| id),
        Some(second),
        "the newest copy is at the path"
    );
}

#[test]
fn should_number_words_across_pages_and_mark_pages_when_an_extraction_is_saved() {
    let mut store = Store::open_in_memory().unwrap();
    let (id, _) = store.record_copy(&copy(1, "a.pdf"), gone).unwrap();
    assert_eq!(store.copies_to_extract(1).unwrap().len(), 1);
    let info = PdfInfo { page_count: 3, title: Some("T".into()), ..PdfInfo::default() };
    let pages = [page(1, "Scaling Laws\nfor models"), page(2, ""), page(3, "End.")];
    store.save_extraction(id, 1, &info, &pages).unwrap();
    assert!(store.copies_to_extract(1).unwrap().is_empty());
    assert_eq!(store.pdf_info(id).unwrap(), info);
    let read = store.pages(id, PageNumber::FIRST, PageNumber::new(3).unwrap()).unwrap();
    assert_eq!(read.len(), 3);
    assert_eq!(read[0].text, "Scaling Laws\nfor models");
    assert_eq!(read[0].words().map(|(word, rect)| (word, rect.x_min)).last(), Some(("models", 3.0)));
    assert!(read[1].boxes.is_empty());
    assert_eq!(
        store.page_marked_text(id).unwrap(),
        "[page 1]\nScaling Laws\nfor models\n\n[page 2]\n\n\n[page 3]\nEnd."
    );
    let stats = store.stats(200).unwrap();
    assert_eq!((stats.pages, stats.words, stats.extracted), (3, 5, 1));
}

#[test]
fn should_replace_pages_when_a_copy_is_extracted_again() {
    let mut store = Store::open_in_memory().unwrap();
    let (id, _) = store.record_copy(&copy(1, "a.pdf"), gone).unwrap();
    store.save_extraction(id, 1, &PdfInfo::default(), &[page(1, "a b"), page(2, "c")]).unwrap();
    store.save_extraction(id, 1, &PdfInfo::default(), &[page(1, "x")]).unwrap();
    assert_eq!(store.copies_to_extract(2).unwrap().len(), 1, "a newer extractor extracts it again");
    let read = store.pages(id, PageNumber::FIRST, PageNumber::new(9).unwrap()).unwrap();
    assert_eq!(read.iter().map(|page| page.text.as_str()).collect::<Vec<_>>(), ["x"]);
}

#[test]
fn should_skip_failed_and_epub_copies_when_choosing_what_to_extract_or_identify() {
    let mut store = Store::open_in_memory().unwrap();
    let (failed, _) = store.record_copy(&copy(1, "broken.pdf"), gone).unwrap();
    store.record_copy(&NewCopy { format: CopyFormat::Epub, ..copy(2, "book.epub") }, gone).unwrap();
    store.save_extraction_failure(failed, 1, "pdfinfo failed").unwrap();
    assert!(store.copies_to_extract(1).unwrap().is_empty());
    assert!(store.copies_to_identify().unwrap().is_empty());
    let stats = store.stats(200).unwrap();
    assert_eq!(stats.extract_failures, [(path("broken.pdf"), "pdfinfo failed".to_owned())]);
    assert_eq!((stats.pdf_copies, stats.epub_copies), (1, 1));
}

#[test]
fn should_retry_only_unidentified_copies_when_identification_is_recorded() {
    let mut store = Store::open_in_memory().unwrap();
    let (found, _) = store.record_copy(&copy(1, "a.pdf"), gone).unwrap();
    let (lost, _) = store.record_copy(&copy(2, "b.pdf"), gone).unwrap();
    for id in [found, lost] {
        store.save_extraction(id, 1, &PdfInfo::default(), &[page(1, "x")]).unwrap();
    }
    let new = NewWork {
        ids: WorkIds { openalex: Some("W1".parse().unwrap()), ..WorkIds::default() },
        title: "A".into(),
        cited_by_count: Some(500),
        ..NewWork::default()
    };
    let work = store.upsert_work(&new, Source::OpenAlex).unwrap();
    store.set_identification(found, Identification::TitleSearch, Some(work)).unwrap();
    store.set_identification(lost, Identification::Unidentified, None).unwrap();
    let pending: Vec<_> = store.copies_to_identify().unwrap().into_iter().map(|copy| copy.path).collect();
    assert_eq!(pending, [path("b.pdf")]);
    assert_eq!(store.copy_work(found).unwrap(), Some(work));
    let stats = store.stats(200).unwrap();
    assert_eq!(stats.unidentified, [path("b.pdf")]);
    assert!(stats.identified_by.contains(&(Identification::TitleSearch, 1)));
    assert_eq!((stats.library_works, stats.library_works_over_citing_cap), (1, 1));
}
