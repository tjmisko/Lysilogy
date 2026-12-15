import { termsOf } from "../lib/modelFields";
import type { CopyFields } from "../types";
import { FieldsAbsent, ModelByline } from "./UnitAtlas";

/**
 * The glossary: terms a model picked as the ones a newcomer needs, with what each means in
 * this paper and a link to the page where it is first used. A term is kept only when its
 * first-use quote was found verbatim on that page.
 */
export function GlossaryView({ title, fields, onOpenPage, onRequest }: {
  title: string;
  fields: CopyFields | null;
  onOpenPage: (page: number) => void;
  onRequest: () => void;
}) {
  const terms = termsOf(fields);
  const glossary = fields?.glossary;
  if (glossary == null || terms.length === 0) {
    return <section className="glossary-view" aria-label="Technical glossary">
      <FieldsAbsent fields={fields} task="glossary" heading="No glossary yet" onRequest={onRequest}>
        <p>The terms of <cite>{title}</cite> a newcomer needs, with what each means here, are written by a model and checked against the page.</p>
      </FieldsAbsent>
      <p className="quiet-message"><kbd>Esc</kbd> back to the overview</p>
    </section>;
  }
  return <section className="glossary-view" aria-label="Technical glossary">
    <header className="glossary-header">
      <span className="eyebrow">Glossary</span>
      <h2>{terms.length} terms in order of first use</h2>
      <ModelByline model={glossary.model} task="glossary" />
    </header>
    <dl className="glossary-terms">
      {terms.map((term) => <div key={`${term.term}-${term.anchor?.page ?? 0}`} className="glossary-term">
        <dt>{term.term}</dt>
        <dd>
          <p>{term.definition}</p>
          {term.anchor !== null && <button type="button" className="first-use" onClick={() => onOpenPage(term.anchor?.page ?? 1)}
            title="Open the page where the term is first used">
            <q>{term.anchor.text}</q> <span>first use, p. {term.anchor.page} →</span>
          </button>}
        </dd>
      </div>)}
    </dl>
    <p className="quiet-message"><kbd>Esc</kbd> back to the overview</p>
  </section>;
}
