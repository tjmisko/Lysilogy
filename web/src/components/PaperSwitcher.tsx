import { useEffect, useMemo, useRef, useState } from "react";

import { bylineOf, type LibraryPaper } from "../lib/library";
import type { CopyId } from "../types";

type PaperSwitcherProps = {
  papers: LibraryPaper[];
  selectedId: CopyId | null;
  onClose: () => void;
  onSelect: (id: CopyId) => void;
};

type Candidate = { paper: LibraryPaper; score: number };

function fuzzyScore(query: string, candidate: string): number | null {
  const needle = query.toLocaleLowerCase().replaceAll(/\s+/gu, "");
  const haystack = candidate.toLocaleLowerCase();
  if (needle.length === 0) return 0;
  let score = 0;
  let cursor = -1;
  for (const character of needle) {
    const next = haystack.indexOf(character, cursor + 1);
    if (next < 0) return null;
    const boundary = next === 0 || /[\s\-—/]/u.test(haystack[next - 1] ?? "");
    score += boundary ? 8 : 2;
    score += next === cursor + 1 ? 5 : Math.max(-8, cursor - next + 1);
    cursor = next;
  }
  return score - haystack.length / 200;
}

function searchableText(paper: LibraryPaper): string {
  return [paper.title, ...paper.authors, paper.year ?? ""].join(" ");
}

export function PaperSwitcher({ papers, selectedId, onClose, onSelect }: PaperSwitcherProps) {
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const [identifiedOnly, setIdentifiedOnly] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const candidates = useMemo(() => {
    const matches = papers.flatMap<Candidate>((paper) => {
      if (identifiedOnly && paper.work === null) return [];
      const score = fuzzyScore(query, searchableText(paper));
      return score === null ? [] : [{ paper, score }];
    });
    return matches.sort((left, right) => {
      if (query.length > 0 && left.score !== right.score) return right.score - left.score;
      const identifiedDifference = Number(right.paper.work !== null) - Number(left.paper.work !== null);
      return identifiedDifference || left.paper.title.localeCompare(right.paper.title);
    });
  }, [identifiedOnly, papers, query]);
  const lastIndex = Math.max(0, candidates.length - 1);
  const activeIndex = Math.min(active, lastIndex);

  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  useEffect(() => {
    itemRefs.current[activeIndex]?.scrollIntoView({ block: "nearest", behavior: "smooth" });
  }, [activeIndex]);

  useEffect(() => {
    const choose = (): void => {
      const candidate = candidates[activeIndex];
      if (candidate !== undefined) onSelect(candidate.paper.copy.id);
    };
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.defaultPrevented) return;
      const typing = document.activeElement === inputRef.current;
      const backward = event.key === "ArrowUp"
        || (!typing && ["h", "k"].includes(event.key))
        || (event.ctrlKey && ["k", "p"].includes(event.key));
      const forward = event.key === "ArrowDown"
        || (!typing && ["j", "l"].includes(event.key))
        || (event.ctrlKey && ["j", "n"].includes(event.key));
      if (backward || (event.key === "Tab" && event.shiftKey)) {
        event.preventDefault();
        setActive((index) => Math.max(0, index - 1));
      } else if (forward || event.key === "Tab") {
        event.preventDefault();
        setActive((index) => Math.min(lastIndex, index + 1));
      } else if (event.key === "Enter") {
        if (event.target instanceof Element && event.target.closest(".switcher-filter") !== null) return;
        event.preventDefault();
        choose();
      } else if (event.key === "Escape") {
        event.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [activeIndex, candidates, lastIndex, onClose, onSelect]);

  return (
    <div className="switcher-backdrop" role="presentation" onMouseDown={onClose}>
      <section
        className="paper-switcher"
        role="dialog"
        aria-modal="true"
        aria-labelledby="switcher-heading"
        onMouseDown={(event) => event.stopPropagation()}
      >
        <header>
          <div>
            <span className="eyebrow">Jump anywhere</span>
            <h2 id="switcher-heading">Switch article</h2>
          </div>
          <kbd>F10</kbd>
        </header>
        <label className="switcher-search">
          <span>›</span>
          <input
            ref={inputRef}
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              setActive(0);
            }}
            placeholder="Fuzzy-find title, author, or year"
            aria-label="Fuzzy-find an article"
          />
        </label>
        <div className="switcher-filter">
          <button type="button" aria-pressed={identifiedOnly} onClick={() => { setIdentifiedOnly((value) => !value); setActive(0); }}>Identified only</button>
          <span>{candidates.length} {candidates.length === 1 ? "paper" : "papers"}</span>
        </div>
        <div className="switcher-results" role="listbox">
          {candidates.map(({ paper }, index) => (
            <button
              key={paper.copy.id}
              ref={(node) => {
                itemRefs.current[index] = node;
              }}
              type="button"
              role="option"
              aria-selected={paper.copy.id === selectedId}
              className={index === activeIndex ? "is-active" : ""}
              onMouseEnter={() => setActive(index)}
              onClick={() => onSelect(paper.copy.id)}
              tabIndex={-1}
            >
              <span className={`status-pip status-${paper.work === null ? "discovered" : "ready"}`} />
              <span>
                <strong>{paper.title}</strong>
                <small>
                  {bylineOf(paper)}
                  {paper.year === null ? "" : ` · ${paper.year}`}
                </small>
              </span>
              {paper.readingStatus !== null && paper.readingStatus !== "unread" && <em>{paper.readingStatus === "read" ? "Read" : "Reading"}</em>}
            </button>
          ))}
          {candidates.length === 0 && <p>No article matches “{query}”.</p>}
        </div>
        <footer>
          <span><kbd>↑/↓</kbd> or <kbd>ctrl+n/p</kbd> move</span>
          <span><kbd>↵</kbd> open</span>
          <span>{candidates.length} matches</span>
        </footer>
      </section>
    </div>
  );
}
