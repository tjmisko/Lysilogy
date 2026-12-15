//! Model runs in the store: the spend ledger, the budget guard, and what a run writes.

use lysilogy::Store;
use lysilogy::fields::{PageIndex, PaperText, admit};
use lysilogy::model::{
    ContentHash, CopyFormat, CopyId, Identification, ModelRunStatus, PageNumber, PaperType, ProviderKind,
    ReadingDepth, Rect, RunFailure, SectionKind, Source, Task, Usd, WorkId,
};
use lysilogy::store::{
    BatchId, Error, FileStamp, ModelField, NewCopy, NewRun, NewWork, PageText, PdfInfo, PromptVersion,
    RunEnd, RunWrites, Usage, WorkIds,
};

const PAGE_ONE: &str = "Sparse Models\nAbstract\nWe show that sparse models generalize better than dense ones.\n1 Introduction\nText.";
const PAGE_TWO: &str =
    "2 Method\nA lasso is a penalized regression that sets small weights to zero.\n3 Results\nDone.";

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

fn usd(amount: f64) -> Usd {
    Usd::try_from(amount).unwrap()
}

/// A store with one identified, extracted two-page copy.
fn paper() -> (Store, CopyId, WorkId) {
    let mut store = Store::open_in_memory().unwrap();
    let new = NewCopy {
        hash: ContentHash::from_digest([1; 32]),
        path: "paper.pdf".parse().unwrap(),
        format: CopyFormat::Pdf,
        stamp: FileStamp { size: 10, modified_ns: 1 },
    };
    let (copy, _) = store.record_copy(&new, |_| false).unwrap();
    let info = PdfInfo { page_count: 2, ..PdfInfo::default() };
    store.save_extraction(copy, 1, &info, &[page(1, PAGE_ONE), page(2, PAGE_TWO)]).unwrap();
    let work = NewWork {
        ids: WorkIds { openalex: Some("W1".parse().unwrap()), ..WorkIds::default() },
        title: "Sparse Models".into(),
        ..NewWork::default()
    };
    let work = store.upsert_work(&work, Source::OpenAlex).unwrap();
    store.set_identification(copy, Identification::TitleSearch, Some(work)).unwrap();
    (store, copy, work)
}

fn new_run(copy: CopyId, version: &PromptVersion, task: Task, estimate: f64) -> NewRun<'_> {
    NewRun {
        provider: ProviderKind::Anthropic,
        model: "claude-opus-5-5",
        task,
        prompt_version: version,
        copy,
        estimate: usd(estimate),
    }
}

fn ended(cost: Option<f64>, failure: Option<RunFailure>) -> RunEnd {
    RunEnd {
        usage: Some(Usage {
            input_tokens: 10,
            output_tokens: 20,
            cache_read_tokens: 30,
            cache_write_tokens: 40,
        }),
        cost: cost.map(usd),
        failure: failure.map(|kind| (kind, "why".to_owned())),
        output: Some("{}".to_owned()),
        admitted: 3,
        dropped: 1,
    }
}

#[test]
fn should_refuse_a_run_when_spend_plus_its_estimate_would_pass_the_budget() {
    let (mut store, copy, _) = paper();
    let version = PromptVersion::of(&["prompt"]);
    let first = store.begin_run(&new_run(copy, &version, Task::Glance, 0.6), usd(1.0)).unwrap();
    assert_eq!(store.model_spend().unwrap(), usd(0.6), "a running call counts at its estimate");
    let refused = store.begin_run(&new_run(copy, &version, Task::Glance, 0.5), usd(1.0)).unwrap_err();
    assert!(matches!(refused, Error::OverBudget { .. }), "{refused}");
    assert!(refused.to_string().contains("budget.max_usd"));
    store.finish_run(first, &ended(Some(0.1), None), None).unwrap();
    assert_eq!(store.model_spend().unwrap(), usd(0.1), "a finished call counts at its cost");
    store.begin_run(&new_run(copy, &version, Task::Glance, 0.5), usd(1.0)).unwrap();
    assert!(
        store.begin_run(&new_run(copy, &version, Task::Glance, 0.0), Usd::ZERO).is_err(),
        "zero allows none"
    );
}

#[test]
fn should_keep_counting_a_run_at_its_estimate_when_its_cost_is_unknown() {
    let (mut store, copy, _) = paper();
    let version = PromptVersion::of(&["prompt"]);
    let run = store.begin_run(&new_run(copy, &version, Task::Glance, 0.25), usd(5.0)).unwrap();
    let lost = RunEnd {
        usage: None,
        cost: None,
        failure: Some((RunFailure::Request, "timeout".into())),
        output: None,
        admitted: 0,
        dropped: 0,
    };
    store.finish_run(run, &lost, None).unwrap();
    assert_eq!(store.model_spend().unwrap(), usd(0.25));
    let record = &store.runs(Some(copy), None).unwrap()[0];
    assert_eq!((record.status, record.failure), (ModelRunStatus::Failed, Some(RunFailure::Request)));
    assert_eq!(record.error.as_deref(), Some("timeout"));
    assert_eq!(record.usage, Usage::default());
}

#[test]
fn should_write_units_outline_and_passages_when_a_structure_run_succeeds() {
    let (mut store, copy, _) = paper();
    let index =
        PageIndex::new([(PageNumber::new(1).unwrap(), PAGE_ONE), (PageNumber::new(2).unwrap(), PAGE_TWO)]);
    let reply = r#"{"outline":[
        {"number":null,"title":"Abstract","level":1,"page":1,"printed_line":"Abstract"},
        {"number":"2","title":"Method","level":1,"page":2,"printed_line":"2 Method"},
        {"number":"9","title":"Missing","level":2,"page":2,"printed_line":"9 Missing Heading"}],
      "units":[
        {"title":"Claim","synthesis":"A. B.","question":"What?","first_entry":0,"last_entry":0,"page_start":1,"page_end":1},
        {"title":"Method","synthesis":"A. B.","question":"How?","first_entry":1,"last_entry":2,"page_start":2,"page_end":2}]}"#;
    let kept = admit(
        Task::Structure,
        &format!(r#"{{"structure":{reply}}}"#),
        &PaperText { index: &index, page_count: 2, work: None },
    )
    .unwrap();
    let version = PromptVersion::of(&["structure"]);
    let run = store.begin_run(&new_run(copy, &version, Task::Structure, 0.1), usd(1.0)).unwrap();
    let end = RunEnd { admitted: kept.admitted, dropped: kept.dropped, ..ended(Some(0.05), None) };
    store.finish_run(run, &end, Some(&kept.writes)).unwrap();
    let sections = store.run_sections(run).unwrap();
    let units: Vec<_> = sections.iter().filter(|s| s.kind == SectionKind::Unit).collect();
    let outline: Vec<_> = sections.iter().filter(|s| s.kind == SectionKind::Outline).collect();
    assert_eq!(units.iter().map(|u| u.title.as_str()).collect::<Vec<_>>(), ["Claim", "Method"]);
    assert_eq!(outline.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Abstract", "Method"]);
    assert_eq!(outline[1].parent, Some(units[1].id));
    assert_eq!(units[0].summary.as_deref(), Some("A. B."));
    let record = &store.runs(Some(copy), Some(Task::Structure)).unwrap()[0];
    assert_eq!((record.admitted, record.dropped, record.status), (2, 1, ModelRunStatus::Succeeded));
    assert_eq!(record.prompt_version, version);
    // The anchor passage is real page text, so the reader can highlight it.
    let words = store.page_words(copy, PageNumber::new(2).unwrap(), PageNumber::new(2).unwrap()).unwrap();
    assert!(words[0].text.starts_with("2 Method"));
}

#[test]
fn should_assert_model_fields_with_their_passages_and_reject_them_when_a_glance_run_succeeds() {
    let (mut store, copy, work) = paper();
    let index =
        PageIndex::new([(PageNumber::new(1).unwrap(), PAGE_ONE), (PageNumber::new(2).unwrap(), PAGE_TWO)]);
    let reply = r#"{"thesis":"Sparse wins.","paper_type":"empirical","headline_result":"Sparse beats dense.",
        "headline_quote":"sparse models generalize better than dense ones","headline_page":1,
        "judgment":"read","judgment_reason":"Short and central."}"#;
    let kept = admit(
        Task::Glance,
        &format!(r#"{{"glance":{reply}}}"#),
        &PaperText { index: &index, page_count: 2, work: Some(work) },
    )
    .unwrap();
    let version = PromptVersion::of(&["glance"]);
    let run = store.begin_run(&new_run(copy, &version, Task::Glance, 0.1), usd(1.0)).unwrap();
    store.finish_run(run, &ended(Some(0.02), None), Some(&kept.writes)).unwrap();
    let fields = store.run_fields(run).unwrap();
    assert_eq!(fields.len(), 4);
    assert_eq!((&fields[0].field, &fields[0].anchor), (&ModelField::Thesis("Sparse wins.".into()), &None));
    assert_eq!(fields[1].field, ModelField::PaperType(PaperType::Empirical));
    assert_eq!(
        fields[2].field,
        ModelField::Judgment { depth: ReadingDepth::Read, reason: "Short and central.".into() }
    );
    let quote = fields[3].anchor.as_ref().unwrap();
    assert_eq!(quote.text, "sparse models generalize better than dense ones.");
    assert_eq!((quote.page.get(), quote.start_word.0, quote.end_word.0), (1, 6, 12));
    // A model field has no column, so rejecting it changes no other value.
    let RunWrites::Fields { .. } = kept.writes else { panic!("field writes") };
    let title_before = store.work(work).unwrap().title;
    store.reject_assertion(fields[0].assertion).unwrap();
    assert_eq!(store.work(work).unwrap().title, title_before);
}

#[test]
fn should_write_nothing_but_the_ledger_when_a_run_fails() {
    let (mut store, copy, _) = paper();
    let version = PromptVersion::of(&["glance"]);
    let run = store.begin_run(&new_run(copy, &version, Task::Glance, 0.1), usd(1.0)).unwrap();
    store.finish_run(run, &ended(Some(0.03), Some(RunFailure::Schema)), None).unwrap();
    assert!(store.run_fields(run).unwrap().is_empty());
    let record = &store.runs(None, None).unwrap()[0];
    assert_eq!(record.failure, Some(RunFailure::Schema));
    assert_eq!(record.cost, Some(usd(0.03)), "a failed call is still billed");
    assert!(record.wall_seconds().is_some());
    assert!(store.finish_run(lysilogy::model::ModelRunId(99), &ended(None, None), None).is_err());
}

#[test]
fn should_list_a_batch_until_each_of_its_runs_finishes_when_runs_are_sent_in_a_batch() {
    let (mut store, copy, _) = paper();
    let version = PromptVersion::of(&["glance"]);
    let first = store.begin_run(&new_run(copy, &version, Task::Glance, 0.1), usd(1.0)).unwrap();
    let second = store.begin_run(&new_run(copy, &version, Task::Glossary, 0.1), usd(1.0)).unwrap();
    let alone = store.begin_run(&new_run(copy, &version, Task::Structure, 0.1), usd(1.0)).unwrap();
    let batch = BatchId::parse("msgbatch_01abc").unwrap();
    store.set_run_batch(&[first, second], &batch).unwrap();
    assert_eq!(
        store.pending_batches().unwrap(),
        std::slice::from_ref(&batch),
        "a run outside a batch is not listed"
    );
    let waiting: Vec<_> = store.batch_runs(&batch).unwrap().into_iter().map(|run| run.id).collect();
    assert_eq!(waiting, [first, second]);
    store.finish_run(first, &ended(Some(0.01), None), None).unwrap();
    assert_eq!(store.batch_runs(&batch).unwrap().len(), 1);
    store.finish_run(second, &ended(None, Some(RunFailure::Request)), None).unwrap();
    assert!(store.pending_batches().unwrap().is_empty());
    let records = store.runs(Some(copy), None).unwrap();
    assert_eq!(records.iter().filter(|run| run.batch.as_ref() == Some(&batch)).count(), 2);
    assert!(records.iter().any(|run| run.id == alone && run.batch.is_none()));
}

#[test]
fn should_refuse_a_batch_id_when_it_could_change_the_url() {
    for bad in ["", "msgbatch/../x", "msgbatch?x=1", "msg batch", "批"] {
        assert_eq!(BatchId::parse(bad), None, "{bad}");
    }
    assert_eq!(
        BatchId::parse("msgbatch_01HkcTjaV5uDC8jWR4ZsDV8d").unwrap().as_str(),
        "msgbatch_01HkcTjaV5uDC8jWR4ZsDV8d"
    );
}
