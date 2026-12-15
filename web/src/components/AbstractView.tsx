import { useEffect, useState } from "react";

import { api } from "../lib/api";
import { paperOfWork, type LibraryPaper } from "../lib/library";
import { glanceOf } from "../lib/modelFields";
import type { CopyDetail, CopyFields, CopyId, Identification, Paged, ReadingDepth, ReadingStatus, WorkCard, WorkDetail, WorkId } from "../types";
import { PaperHeading } from "./PaperHeading";
import { FieldsAbsent, ModelByline } from "./UnitAtlas";
import "./AbstractView.css";

type AbstractViewProps = {
  copy: CopyDetail;
  /** Null for a file whose work is unknown. */
  work: WorkDetail | null;
  /** Library papers, to open a cited or citing work that is in the library. */
  papers: readonly LibraryPaper[];
  onOpenCopy: (copy: CopyId) => void;
  onReadingStatus: (status: ReadingStatus) => void;
  onContinue: () => void;
  fields: CopyFields | null;
  onOpenPage: (page: number) => void;
  onRequestFields: () => void;
};

const DEPTH: Readonly<Record<ReadingDepth, string>> = {
  read: "Read it",
  skim: "Skim it",
  glance: "A glance is enough",
};

/** Thesis, type, headline result with its quote, and the read/skim/glance judgment, all from a model. */
function GlanceCard({ fields, onOpenPage, onRequest }: { fields: CopyFields | null; onOpenPage: (page: number) => void; onRequest: () => void }) {
  const glance = glanceOf(fields);
  const model = fields?.glance?.model;
  if (glance === null || model === undefined) {
    return <FieldsAbsent fields={fields} task="glance" heading="No glance fields yet" onRequest={onRequest}>
      <p>A model reads the paper for its thesis, its type, its headline result and whether to read, skim or glance at it.</p>
    </FieldsAbsent>;
  }
  const quote = glance.headline?.anchor ?? null;
  return <article className="glance-card" aria-label="Glance fields written by a model">
    <header>
      <ModelByline model={model} task="glance" />
      {glance.paperType !== null && <span className="glance-type">{glance.paperType}</span>}
    </header>
    {glance.thesis !== null && <p className="glance-thesis">{glance.thesis}</p>}
    {glance.headline === null
      ? <p className="glance-missing">No headline result: the model's quote for it was not found on the page.</p>
      : <div className="glance-headline">
        <span className="eyebrow">Headline result</span>
        <p>{glance.headline.text}</p>
        {quote !== null && <button type="button" className="glance-quote" onClick={() => onOpenPage(quote.page)}
          title="Open the page this quote is printed on">
          <q>{quote.text}</q> <span>p. {quote.page} →</span>
        </button>}
      </div>}
    {glance.judgment !== null && <p className="glance-judgment" data-depth={glance.judgment.depth}>
      <strong>{DEPTH[glance.judgment.depth]}.</strong> {glance.judgment.reason}
    </p>}
  </article>;
}

const PAGE = 25;
const STATUSES: readonly ReadingStatus[] = ["unread", "reading", "read"];

const IDENTIFICATION: Readonly<Record<Exclude<Identification, "unidentified">, string>> = {
  doi: "by the DOI printed in the paper",
  arxiv: "by the arXiv ID printed in the paper",
  title_search: "by an OpenAlex title search",
};

function identifierLinks(work: WorkDetail): { label: string; value: string; href: string }[] {
  const links: { label: string; value: string; href: string }[] = [];
  if (work.ids.doi !== null) links.push({ label: "DOI", value: work.ids.doi, href: `https://doi.org/${work.ids.doi.split("/").map(encodeURIComponent).join("/")}` });
  if (work.ids.arxiv !== null) links.push({ label: "arXiv", value: work.ids.arxiv, href: `https://arxiv.org/abs/${work.ids.arxiv}` });
  if (work.ids.openalex !== null) links.push({ label: "OpenAlex", value: work.ids.openalex, href: `https://openalex.org/${work.ids.openalex}` });
  return links;
}

function firstAuthor(card: WorkCard): string {
  const first = card.authors[0]?.name;
  if (first === undefined) return "Unknown author";
  return card.author_count > 1 ? `${first} et al.` : first;
}

/** One page after another of a work's references or citing works, oldest first. */
function CitationList({ work, direction, total, papers, onOpenCopy }: {
  work: WorkId;
  direction: "references" | "cited-by";
  total: number;
  papers: readonly LibraryPaper[];
  onOpenCopy: (copy: CopyId) => void;
}) {
  const [loaded, setLoaded] = useState<{ work: WorkId; items: WorkCard[]; total: number } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const items = loaded?.work === work ? loaded.items : [];

  useEffect(() => {
    const controller = new AbortController();
    const fetchPage = direction === "references" ? api.references : api.citedBy;
    fetchPage(work, 0, PAGE, controller.signal).then((page: Paged<WorkCard>) => {
      setLoaded({ work, items: page.items, total: page.total });
    }).catch((reason: unknown) => {
      if (!controller.signal.aborted) setError(reason instanceof Error ? reason.message : "Could not load the citations.");
    });
    return () => controller.abort();
  }, [direction, work]);

  const more = (): void => {
    setLoading(true);
    const fetchPage = direction === "references" ? api.references : api.citedBy;
    fetchPage(work, items.length, PAGE).then((page) => {
      setLoaded((current) => current === null || current.work !== work ? current
        : { work, items: [...current.items, ...page.items], total: page.total });
    }).catch((reason: unknown) => {
      setError(reason instanceof Error ? reason.message : "Could not load more citations.");
    }).finally(() => setLoading(false));
  };

  if (error !== null) return <p className="context-empty">{error}</p>;
  if (total === 0) {
    return <p className="context-empty">{direction === "references"
      ? "OpenAlex lists no references for this work."
      : "No citing works are in the graph."}</p>;
  }
  if (loaded?.work !== work) return <p className="context-empty">Loading…</p>;
  return <>
    <ol className="citation-list">
      {items.map((card) => {
        const local = card.in_library ? paperOfWork(papers, card.id) : undefined;
        return <li key={card.id} className={local === undefined ? "" : "is-local"}>
          <span className="citation-year">{card.year ?? "n.d."}</span>
          <span className="citation-body">
            {local === undefined ? <strong>{card.title}</strong>
              : <button type="button" className="citation-open" onClick={() => onOpenCopy(local.copy.id)}
                title="Open this paper from the library">{card.title} ↗</button>}
            <small>{firstAuthor(card)}{card.venue === null ? "" : ` · ${card.venue.name}`}
              {card.cited_by_count === null ? "" : ` · cited by ${card.cited_by_count}`}</small>
          </span>
        </li>;
      })}
    </ol>
    {items.length < loaded.total && <button type="button" className="citation-more" disabled={loading} onClick={more}>
      {loading ? "Loading…" : `Show more (${loaded.total - items.length} left)`}
    </button>}
  </>;
}

/** The Abstract view: who wrote the paper, where it appeared, what it says and how it is cited. */
export function AbstractView({ copy, work, papers, onOpenCopy, onReadingStatus, onContinue, fields, onOpenPage, onRequestFields }: AbstractViewProps) {
  if (work === null) {
    return <section className="abstract-view" aria-label="Paper record">
      <PaperHeading title={copy.pdf_title ?? copy.path} authors={copy.pdf_author === null ? [] : [copy.pdf_author]} year={null} />
      <article className="authored-abstract">
        <header><div><span className="eyebrow">Not identified</span><h2>No OpenAlex record</h2></div></header>
        <p className="missing-abstract">
          Ingest matched no OpenAlex record to this file, so it has no authors, venue, abstract or citations.
          The title and author above come from the PDF's own metadata. Glance fields and a glossary belong to a
          work, so a model can give this file logical units but not those.
        </p>
      </article>
      <CopyFacts copy={copy} />
      <Continuation onContinue={onContinue} />
    </section>;
  }

  const status = work.reading_state?.status ?? "unread";
  return <section className="abstract-view" aria-label="Paper abstract and record">
    <PaperHeading title={work.title} authors={work.authors.map((author) => author.name)} year={work.year} />

    <article className="work-record" aria-label="Record">
      <dl>
        {work.venue !== null && <div><dt>Venue</dt><dd>{work.venue.name}
          {work.venue.publisher !== null && <small> · {work.venue.publisher}</small>}</dd></div>}
        {work.kind !== null && <div><dt>Type</dt><dd>{work.kind.replaceAll("-", " ")}</dd></div>}
        {work.cited_by_count !== null && <div><dt>Cited by</dt><dd>{work.cited_by_count.toLocaleString()}
          <small> in OpenAlex · {work.cited_by_in_graph} in the graph</small></dd></div>}
        {identifierLinks(work).map((link) => <div key={link.label}><dt>{link.label}</dt>
          <dd><a href={link.href} target="_blank" rel="noreferrer">{link.value}</a></dd></div>)}
      </dl>
      <div className="reading-status" role="group" aria-label="Reading status">
        {STATUSES.map((value) => <button key={value} type="button" aria-pressed={status === value}
          onClick={() => onReadingStatus(value)}>{value}</button>)}
      </div>
    </article>

    {work.topics.length > 0 && <ul className="work-topics" aria-label="OpenAlex topics">
      {work.topics.map((topic) => <li key={topic.topic} title={`OpenAlex score ${topic.score.toFixed(2)}`}>{topic.name}</li>)}
    </ul>}

    <article className="authored-abstract">
      <header><div><span className="eyebrow">From OpenAlex</span><h2>Abstract</h2></div></header>
      {work.abstract === null
        ? <p className="missing-abstract">OpenAlex has no abstract for this work. Open the Text view to read the paper's own.</p>
        : <p>{work.abstract}</p>}
    </article>

    <GlanceCard fields={fields} onOpenPage={onOpenPage} onRequest={onRequestFields} />

    <section className="reading-context" aria-label="Citations">
      <article className="reading-context-card">
        <span className="eyebrow">Before the paper</span>
        <h2>References <small>{work.references_in_graph}</small></h2>
        <CitationList work={work.id} direction="references" total={work.references_in_graph} papers={papers} onOpenCopy={onOpenCopy} />
      </article>
      <article className="reading-context-card">
        <span className="eyebrow">After the paper</span>
        <h2>Cited by <small>{work.cited_by_in_graph}</small></h2>
        <CitationList work={work.id} direction="cited-by" total={work.cited_by_in_graph} papers={papers} onOpenCopy={onOpenCopy} />
      </article>
    </section>

    <CopyFacts copy={copy} />
    <Continuation onContinue={onContinue} />
  </section>;
}

function CopyFacts({ copy }: { copy: CopyDetail }) {
  return <p className="copy-facts">
    <span>{copy.path}</span>
    <span>{copy.format.toUpperCase()}{copy.page_count === null ? "" : ` · ${copy.page_count} pages`}{copy.version === "unknown" ? "" : ` · ${copy.version}`}</span>
    {copy.identified_by !== null && copy.identified_by !== "unidentified" && <span>Identified {IDENTIFICATION[copy.identified_by]}</span>}
    {copy.extract_error !== null && <span className="copy-facts-error">No text: {copy.extract_error}</span>}
  </p>;
}

function Continuation({ onContinue }: { onContinue: () => void }) {
  return <footer className="view-continuation">
    <div>
      <span className="eyebrow">Next level</span>
      <strong>See the paper's pages.</strong>
    </div>
    <button type="button" onClick={onContinue}>
      Continue to overview <span>02 →</span>
    </button>
  </footer>;
}
