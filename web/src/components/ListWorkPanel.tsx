import { statusGlyph, type ModelNode } from "../lib/listViews";

/** The side panel `↵` opens on a work that is not in the library, or on a claim. */
export function ListWorkPanel(props: { node: ModelNode; onClose: () => void }) {
  const { node, onClose } = props;
  const work = node.work;
  const authors = work?.authors.map((author) => author.name) ?? [];
  return (
    <aside className="list-panel" aria-label="Paper details" data-node-id={node.id}>
      <header>
        <h2>{work?.title ?? node.label ?? "Untitled"}</h2>
        <button type="button" aria-label="Close details" onClick={onClose}>×</button>
      </header>
      {work !== null && <>
        <p className="list-panel-line">
          {authors.length > 0 ? authors.join(", ") + (work.author_count > authors.length ? " et al." : "") : "Unknown author"}
          {work.year !== null && ` · ${work.year}`}
        </p>
        {work.venue !== null && <p className="list-panel-line">{work.venue.name}</p>}
        <p className="list-panel-line" data-status={node.status}>{statusGlyph(node.status)} {node.status}</p>
        <p className="list-panel-line">{work.in_library ? "In your library." : "Not in your library."}{work.cited_by_count === null ? "" : ` Cited by ${work.cited_by_count.toLocaleString()}.`}</p>
      </>}
      {node.kind === "claim" && <p className="list-panel-line">A claim: an idea to find a paper for. It has no reading status.</p>}
      <div className="list-panel-block">
        <p className="list-panel-label">Added</p>
        <p className="list-panel-line">{node.addedAt.slice(0, 10) || "Unknown"}</p>
        {node.note !== null && <p className="list-panel-line">Note: {node.note}</p>}
      </div>
    </aside>
  );
}
