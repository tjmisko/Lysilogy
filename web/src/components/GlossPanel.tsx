/** The glossary view. Terms are a model field that is not generated yet, so it says so. */
export function GlossaryView({ title }: { title: string }) {
  return <section className="glossary-view" aria-label="Technical glossary">
    <div className="glossary-empty">
      <span className="eyebrow">Glossary</span>
      <h2>No glossary yet</h2>
      <p>
        The technical terms of <cite>{title}</cite>, with plain-language and technical definitions, are a model
        field. No model has read this paper yet, so there are no terms to show.
      </p>
      <p className="quiet-message"><kbd>Esc</kbd> back to the overview</p>
    </div>
  </section>;
}
