import type { ReadingIndex } from "../lib/readingIndex";

type PlainTextProps = {
  title: string;
  index: ReadingIndex | null;
  error: string | null;
  onOpenPage: (page: number) => void;
};

/** The extracted text of every page, block by block, with a link back to each PDF page. */
export function PlainText({ title, index, error, onOpenPage }: PlainTextProps) {
  if (error !== null) return <p className="inline-error">{error}</p>;
  if (index === null) return <div className="center-state"><span className="loader large" /><p>Loading the extracted text…</p></div>;
  return <article className="plain-text" aria-label={`Extracted text of ${title}`}>
    {index.pages.map((page) => {
      const blocks = index.objects.paragraph.filter((block) => block.start >= page.start && block.end <= page.end);
      return <section key={page.number} className="plain-text-page" aria-label={`Page ${page.number}`}>
        <button type="button" className="plain-text-page-number" onClick={() => onOpenPage(page.number)}
          title="Open this page in the PDF">p. {page.number}</button>
        {blocks.length === 0
          ? <p className="plain-text-empty">No text was extracted from this page.</p>
          : blocks.map((block) => <p key={block.start}>{index.text.slice(block.start, block.end).replace(/\s*\n\s*/gu, " ")}</p>)}
      </section>;
    })}
  </article>;
}
