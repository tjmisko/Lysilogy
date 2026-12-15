import { useEffect, useMemo, useRef, useState } from "react";

import { api } from "../lib/api";
import { dialogDirection, isTypingTarget, useDialogKeys } from "../lib/dialogKeys";
import type { NewListNode, Paged, WorkCard, WorkId } from "../types";
import { DialogShell } from "./ListDialogShell";

const SEARCH_DEBOUNCE_MS = 180;
/** The most works `A` lists and ticks at once. */
const CHECK_LIMIT = 100;
const SEARCH_LIMIT = 30;

function failureMessage(reason: unknown): string {
  return reason instanceof Error ? reason.message : "The request failed.";
}

function workLine(work: WorkCard): string {
  const authors = work.authors.slice(0, 2).map((author) => author.name).join(", ");
  return [authors, work.year === null ? "" : String(work.year)].filter((part) => part !== "").join(" · ");
}

// ---- A generic list of choices -------------------------------------------------------------

export type Choice = { id: string; label: string; detail?: string; checked?: boolean };

/** Pick one choice (`↵`) or tick several (`space`, then `↵`). Used for topics and edges. */
export function ChoiceDialog(props: {
  eyebrow: string;
  title: string;
  choices: readonly Choice[];
  multiple: boolean;
  emptyText: string;
  confirmLabel: string;
  onConfirm: (ids: string[]) => void;
  onClose: () => void;
}) {
  const { eyebrow, title, choices, multiple, emptyText, confirmLabel, onConfirm, onClose } = props;
  const [active, setActive] = useState(0);
  const [checked, setChecked] = useState<ReadonlySet<string>>(() => new Set(choices.filter((choice) => choice.checked === true).map((choice) => choice.id)));
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const last = Math.max(0, choices.length - 1);
  const at = Math.min(active, last);

  useEffect(() => {
    itemRefs.current[at]?.scrollIntoView({ block: "nearest" });
  }, [at]);

  useDialogKeys((event) => {
    if (event.key === "Escape" || (event.key === "q" && !isTypingTarget(event.target))) {
      onClose();
      return true;
    }
    const direction = dialogDirection(event);
    if (direction !== null) {
      setActive((index) => Math.max(0, Math.min(last, index + direction)));
      return true;
    }
    if (event.key === " " && multiple) {
      const choice = choices[at];
      if (choice === undefined) return true;
      setChecked((current) => {
        const next = new Set(current);
        if (next.has(choice.id)) next.delete(choice.id);
        else next.add(choice.id);
        return next;
      });
      return true;
    }
    if (event.key === "Enter") {
      if (multiple) onConfirm([...checked]);
      else if (choices[at] !== undefined) onConfirm([choices[at].id]);
      return true;
    }
    return false;
  });

  return (
    <DialogShell
      eyebrow={eyebrow}
      title={title}
      onClose={onClose}
      footer={<>
        <span><kbd>j/k</kbd> move</span>
        {multiple && <span><kbd>space</kbd> toggle</span>}
        <span><kbd>↵</kbd> {confirmLabel}</span>
        <span><kbd>esc</kbd> cancel</span>
      </>}
    >
      <div className="switcher-results" role="listbox" aria-multiselectable={multiple}>
        {choices.map((choice, index) => (
          <button
            key={choice.id}
            ref={(node) => { itemRefs.current[index] = node; }}
            type="button"
            role="option"
            aria-selected={multiple ? checked.has(choice.id) : index === at}
            className={index === at ? "is-active" : ""}
            tabIndex={-1}
            onMouseEnter={() => setActive(index)}
            onClick={() => {
              if (!multiple) onConfirm([choice.id]);
              else setChecked((current) => {
                const next = new Set(current);
                if (next.has(choice.id)) next.delete(choice.id);
                else next.add(choice.id);
                return next;
              });
            }}
          >
            <span className="list-choice-mark" aria-hidden="true">{multiple ? (checked.has(choice.id) ? "☑" : "☐") : ""}</span>
            <span><strong>{choice.label}</strong>{choice.detail !== undefined && <small>{choice.detail}</small>}</span>
          </button>
        ))}
        {choices.length === 0 && <p>{emptyText}</p>}
      </div>
    </DialogShell>
  );
}

// ---- Add by name (`a`) ---------------------------------------------------------------------

type AddRow = { kind: "work"; work: WorkCard } | { kind: "topic" | "claim" };

/** Search every work in the graph by title or author; the typed text can also become a topic or a claim. */
export function AddByNameDialog(props: {
  existingWorkIds: ReadonlySet<WorkId>;
  onAdd: (add: NewListNode) => void;
  onClose: () => void;
}) {
  const { existingWorkIds, onAdd, onClose } = props;
  const [query, setQuery] = useState("");
  const [found, setFound] = useState<{ text: string; works: WorkCard[]; problem: string | null } | null>(null);
  const [active, setActive] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const text = query.trim();

  useEffect(() => { inputRef.current?.focus(); }, []);

  useEffect(() => {
    if (text === "") return;
    const controller = new AbortController();
    const timer = window.setTimeout(() => {
      api.searchWorks(text, SEARCH_LIMIT, controller.signal).then((page: Paged<WorkCard>) => {
        setFound({ text, works: page.items, problem: null });
      }).catch((reason: unknown) => {
        if (!controller.signal.aborted) setFound({ text, works: [], problem: failureMessage(reason) });
      });
    }, SEARCH_DEBOUNCE_MS);
    return () => {
      controller.abort();
      window.clearTimeout(timer);
    };
  }, [text]);

  const current = found !== null && found.text === text ? found : null;
  const rows = useMemo<AddRow[]>(() => text === "" ? [] : [
    ...(current?.works ?? []).map((work): AddRow => ({ kind: "work", work })),
    { kind: "topic" },
    { kind: "claim" },
  ], [current, text]);
  const last = Math.max(0, rows.length - 1);
  const at = Math.min(active, last);

  useEffect(() => {
    itemRefs.current[at]?.scrollIntoView({ block: "nearest" });
  }, [at]);

  const choose = (row: AddRow | undefined): void => {
    if (row === undefined) return;
    if (row.kind === "work") {
      if (!existingWorkIds.has(row.work.id)) onAdd({ kind: "work", work: row.work.id });
      return;
    }
    onAdd({ kind: row.kind, label: text });
  };

  useDialogKeys((event) => {
    if (event.key === "Escape") {
      onClose();
      return true;
    }
    const direction = dialogDirection(event);
    if (direction !== null) {
      setActive((index) => Math.max(0, Math.min(last, index + direction)));
      return true;
    }
    if (event.key === "Enter") {
      choose(rows[at]);
      return true;
    }
    return false;
  });

  return (
    <DialogShell
      eyebrow="Add to this list"
      title="Add by name"
      hint="a"
      onClose={onClose}
      footer={<>
        <span><kbd>↑/↓</kbd> or <kbd>ctrl+n/p</kbd> move</span>
        <span><kbd>↵</kbd> add</span>
        <span><kbd>esc</kbd> cancel</span>
      </>}
    >
      <label className="switcher-search">
        <span>›</span>
        <input
          ref={inputRef}
          value={query}
          maxLength={500}
          onChange={(event) => { setQuery(event.target.value); setActive(0); }}
          placeholder="Title or author"
          aria-label="Add a paper by name"
          autoComplete="off"
          spellCheck={false}
        />
      </label>
      <div className="switcher-results" role="listbox">
        {rows.map((row, index) => {
          const onList = row.kind === "work" && existingWorkIds.has(row.work.id);
          return (
            <button
              key={row.kind === "work" ? `work-${row.work.id}` : row.kind}
              ref={(node) => { itemRefs.current[index] = node; }}
              type="button"
              role="option"
              aria-selected={index === at}
              aria-disabled={onList}
              className={`${index === at ? "is-active" : ""} ${onList ? "is-muted" : ""}`}
              tabIndex={-1}
              onMouseEnter={() => setActive(index)}
              onClick={() => choose(row)}
            >
              <span className="list-choice-mark" aria-hidden="true">{row.kind === "work" ? "" : row.kind === "topic" ? "#" : "?"}</span>
              {row.kind === "work"
                ? <span><strong>{row.work.title}</strong><small>{workLine(row.work) || "No details"}</small></span>
                : row.kind === "topic"
                  ? <span><strong>Add “{text}” as a topic</strong><small>Topics group papers; file papers under one with T.</small></span>
                  : <span><strong>Add “{text}” as a claim</strong><small>An idea to find a paper for; it has no reading status.</small></span>}
              {row.kind === "work" && <em>{onList ? "on list" : row.work.in_library ? "in library" : ""}</em>}
            </button>
          );
        })}
        {text === "" && <p>Type a title or an author.</p>}
        {text !== "" && current === null && <p>Searching…</p>}
        {current?.problem != null && <p role="alert">{current.problem}</p>}
      </div>
    </DialogShell>
  );
}

// ---- Add from references or cited-by (`A`) -------------------------------------------------

export type ReferenceDirection = "references" | "cited_by";

/**
 * A checklist of the work's references or citing works (`Tab` switches), the first
 * CHECK_LIMIT of each. `↵` adds every ticked work, or the active one when none is ticked.
 */
export function ReferencesDialog(props: {
  workId: WorkId;
  title: string;
  existingWorkIds: ReadonlySet<WorkId>;
  onAdd: (workIds: WorkId[], direction: ReferenceDirection) => void;
  onClose: () => void;
}) {
  const { workId, title, existingWorkIds, onAdd, onClose } = props;
  const [direction, setDirection] = useState<ReferenceDirection>("references");
  const [loaded, setLoaded] = useState<{ direction: ReferenceDirection; page: Paged<WorkCard> | null; problem: string | null } | null>(null);
  const [checked, setChecked] = useState<ReadonlySet<WorkId>>(() => new Set());
  const [active, setActive] = useState(0);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);

  useEffect(() => {
    const controller = new AbortController();
    const fetch = direction === "references" ? api.references : api.citedBy;
    fetch(workId, 0, CHECK_LIMIT, controller.signal).then((page) => setLoaded({ direction, page, problem: null })).catch((reason: unknown) => {
      if (!controller.signal.aborted) setLoaded({ direction, page: null, problem: failureMessage(reason) });
    });
    return () => controller.abort();
  }, [direction, workId]);

  const current = loaded?.direction === direction ? loaded : null;
  const candidates = useMemo(() => (current?.page?.items ?? []).filter((work) => work.id !== workId), [current, workId]);
  const last = Math.max(0, candidates.length - 1);
  const at = Math.min(active, last);

  useEffect(() => {
    itemRefs.current[at]?.scrollIntoView({ block: "nearest" });
  }, [at]);

  const toggle = (id: WorkId): void => {
    if (existingWorkIds.has(id)) return;
    setChecked((now) => {
      const next = new Set(now);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  useDialogKeys((event) => {
    if (event.key === "Escape" || event.key === "q") {
      onClose();
      return true;
    }
    if (event.key === "Tab") {
      setDirection((now) => now === "references" ? "cited_by" : "references");
      setChecked(new Set());
      setActive(0);
      return true;
    }
    const move = dialogDirection(event);
    if (move !== null) {
      setActive((index) => Math.max(0, Math.min(last, index + move)));
      return true;
    }
    if (event.key === " ") {
      const candidate = candidates[at];
      if (candidate !== undefined) toggle(candidate.id);
      return true;
    }
    if (event.key === "Enter") {
      const one = candidates[at];
      const chosen = checked.size > 0 ? [...checked] : one !== undefined && !existingWorkIds.has(one.id) ? [one.id] : [];
      if (chosen.length > 0) onAdd(chosen, direction);
      return true;
    }
    return false;
  });

  const total = current?.page?.total ?? 0;
  return (
    <DialogShell
      eyebrow={direction === "references" ? "References of" : "Cited by"}
      title={title}
      hint="A"
      onClose={onClose}
      footer={<>
        <span><kbd>j/k</kbd> move</span>
        <span><kbd>space</kbd> tick</span>
        <span><kbd>tab</kbd> {direction === "references" ? "cited-by" : "references"}</span>
        <span><kbd>↵</kbd> add {checked.size > 0 ? checked.size : "this one"}</span>
        <span><kbd>esc</kbd> cancel</span>
      </>}
    >
      <div className="switcher-results" role="listbox" aria-multiselectable="true">
        {candidates.map((work, index) => {
          const onList = existingWorkIds.has(work.id);
          return (
            <button
              key={work.id}
              ref={(node) => { itemRefs.current[index] = node; }}
              type="button"
              role="option"
              aria-selected={checked.has(work.id)}
              aria-disabled={onList}
              className={`${index === at ? "is-active" : ""} ${onList ? "is-muted" : ""}`}
              tabIndex={-1}
              onMouseEnter={() => setActive(index)}
              onClick={() => toggle(work.id)}
            >
              <span className="list-choice-mark" aria-hidden="true">{onList ? "·" : checked.has(work.id) ? "☑" : "☐"}</span>
              <span><strong>{work.title}</strong><small>{workLine(work) || "No details"}</small></span>
              <em>{onList ? "on list" : work.in_library ? "in library" : ""}</em>
            </button>
          );
        })}
        {current === null && <p role="status">Loading…</p>}
        {current?.problem != null && <p role="alert">{current.problem}</p>}
        {current?.page != null && candidates.length === 0 && <p>{direction === "references" ? "No references of this paper are in the graph." : "No papers citing it are in the graph."}</p>}
        {total > candidates.length + 1 && <p>Showing the oldest {candidates.length} of {total}.</p>}
      </div>
    </DialogShell>
  );
}
