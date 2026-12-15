import { useEffect, useMemo, useRef, useState } from "react";

import { ApiError, api } from "../lib/api";
import { dialogDirection, useDialogKeys } from "../lib/dialogKeys";
import { announceListsChanged, type PickerTarget } from "../lib/listEvents";
import { listErrorMessage } from "../lib/listKeys";
import { rankByName } from "../lib/listSearch";
import type { ListId, ListNode, ListSummary } from "../types";
import { DialogShell } from "./ListDialogShell";

type Stage =
  | { kind: "lists" }
  | { kind: "topics"; list: ListSummary; topics: ListNode[]; active: number };

function failureMessage(reason: unknown, fallback: string): string {
  if (reason instanceof ApiError) return listErrorMessage({ message: reason.message, code: reason.code });
  return reason instanceof Error ? reason.message : fallback;
}

/** `Y`: add the work to a list. Fuzzy-find, `↵` add, `ctrl+↵` create from the typed name, `Tab` file under a topic. */
export function ListPicker(props: {
  target: PickerTarget;
  onClose: () => void;
  /** Called after a successful add with a line for the status toast. */
  onDone: (message: string) => void;
}) {
  const { target, onClose, onDone } = props;
  const [lists, setLists] = useState<ListSummary[] | null>(null);
  const [memberOf, setMemberOf] = useState<ReadonlySet<ListId>>(() => new Set());
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const [stage, setStage] = useState<Stage>({ kind: "lists" });
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);

  useEffect(() => { inputRef.current?.focus(); }, []);

  useEffect(() => {
    const controller = new AbortController();
    api.lists(controller.signal).then((found) => setLists(found.filter((list) => list.archived_at === null))).catch((reason: unknown) => {
      if (controller.signal.aborted) return;
      setLists([]);
      setProblem(failureMessage(reason, "Could not load the lists."));
    });
    api.workLists(target.work, controller.signal).then((found) => setMemberOf(new Set(found.map((list) => list.id)))).catch(() => {
      // Without memberships the picker still adds; the server answers item_exists.
    });
    return () => controller.abort();
  }, [target.work]);

  const ranked = useMemo(() => rankByName(lists ?? [], query), [lists, query]);
  const last = Math.max(0, ranked.length - 1);
  const at = Math.min(active, last);

  useEffect(() => {
    itemRefs.current[stage.kind === "lists" ? at : stage.active]?.scrollIntoView({ block: "nearest" });
  }, [at, stage]);

  const finish = (list: { name: string }): void => {
    announceListsChanged();
    onDone(`Added to “${list.name}”.`);
  };

  const add = async (list: ListSummary, topic: ListNode | undefined): Promise<void> => {
    setBusy(true);
    setProblem(null);
    try {
      const node = await api.addListNode(list.id, { kind: "work", work: target.work });
      if (topic !== undefined) await api.addListEdge(list.id, { from: topic.id, to: node.id, kind: "covers" });
      finish(list);
    } catch (reason: unknown) {
      if (reason instanceof ApiError && reason.code === "item_exists") setMemberOf((current) => new Set(current).add(list.id));
      setProblem(failureMessage(reason, "Could not add."));
    } finally {
      setBusy(false);
    }
  };

  const createAndAdd = async (): Promise<void> => {
    const name = query.trim();
    if (name === "") {
      setProblem("Type a name first, then press ctrl+↵ to create the list.");
      return;
    }
    setBusy(true);
    setProblem(null);
    try {
      const created = await api.createList(name);
      await api.addListNode(created.list.id, { kind: "work", work: target.work });
      finish(created.list);
    } catch (reason: unknown) {
      setProblem(failureMessage(reason, "Could not create the list."));
      announceListsChanged();
    } finally {
      setBusy(false);
    }
  };

  const openTopics = async (list: ListSummary): Promise<void> => {
    setBusy(true);
    setProblem(null);
    try {
      const detail = await api.list(list.id);
      setStage({ kind: "topics", list, topics: detail.nodes.filter((node) => node.kind === "topic"), active: 0 });
    } catch (reason: unknown) {
      setProblem(failureMessage(reason, "Could not read the list."));
    } finally {
      setBusy(false);
    }
  };

  useDialogKeys((event) => {
    if (busy) return true;
    if (event.key === "Escape") {
      if (stage.kind === "topics") setStage({ kind: "lists" });
      else onClose();
      return true;
    }
    const move = dialogDirection(event);
    if (stage.kind === "topics") {
      if (move !== null) {
        setStage({ ...stage, active: Math.max(0, Math.min(stage.topics.length, stage.active + move)) });
        return true;
      }
      if (event.key === "Enter") {
        void add(stage.list, stage.topics[stage.active - 1]);
        return true;
      }
      return false;
    }
    if (move !== null) {
      setActive((index) => Math.max(0, Math.min(last, index + move)));
      return true;
    }
    if (event.key === "Tab") {
      const list = ranked[at];
      if (list !== undefined) void openTopics(list);
      return true;
    }
    if (event.key === "Enter") {
      const list = ranked[at];
      if (event.ctrlKey) void createAndAdd();
      else if (list !== undefined) void add(list, undefined);
      else if (query.trim() !== "") setProblem("No list matches. Press ctrl+↵ to create it.");
      return true;
    }
    return false;
  });

  const label = target.title.length > 60 ? `${target.title.slice(0, 59)}…` : target.title;
  if (stage.kind === "topics") {
    const choices = [{ id: 0, label: "No topic" }, ...stage.topics.map((topic) => ({ id: topic.id, label: topic.label ?? "Topic" }))];
    return (
      <DialogShell
        eyebrow={`Add to “${stage.list.name}”`}
        title="Choose a topic"
        hint="Tab"
        onClose={() => setStage({ kind: "lists" })}
        footer={<><span><kbd>j/k</kbd> move</span><span><kbd>↵</kbd> add</span><span><kbd>esc</kbd> back</span></>}
      >
        <div className="switcher-results" role="listbox">
          {choices.map((choice, index) => (
            <button
              key={choice.id}
              ref={(node) => { itemRefs.current[index] = node; }}
              type="button"
              role="option"
              aria-selected={index === stage.active}
              className={index === stage.active ? "is-active" : ""}
              tabIndex={-1}
              onMouseEnter={() => setStage({ ...stage, active: index })}
              onClick={() => void add(stage.list, stage.topics[index - 1])}
            >
              <span className="list-choice-mark" aria-hidden="true" />
              <span><strong>{choice.label}</strong></span>
            </button>
          ))}
        </div>
        {problem !== null && <p className="list-dialog-problem" role="alert">{problem}</p>}
      </DialogShell>
    );
  }

  return (
    <DialogShell
      eyebrow={`Add “${label}”`}
      title="Add to a list"
      hint="Y"
      onClose={onClose}
      footer={<>
        <span><kbd>↑/↓</kbd> or <kbd>ctrl+n/p</kbd> move</span>
        <span><kbd>↵</kbd> add</span>
        <span><kbd>ctrl+↵</kbd> new list</span>
        <span><kbd>tab</kbd> topic</span>
        <span><kbd>esc</kbd> cancel</span>
      </>}
    >
      <label className="switcher-search">
        <span>›</span>
        <input
          ref={inputRef}
          value={query}
          maxLength={120}
          onChange={(event) => { setQuery(event.target.value); setActive(0); setProblem(null); }}
          placeholder="Find a list, or type a new name"
          aria-label="Find a list"
          autoComplete="off"
          spellCheck={false}
        />
      </label>
      <div className="switcher-results" role="listbox">
        {ranked.map((list, index) => (
          <button
            key={list.id}
            ref={(node) => { itemRefs.current[index] = node; }}
            type="button"
            role="option"
            aria-selected={index === at}
            className={index === at ? "is-active" : ""}
            tabIndex={-1}
            onMouseEnter={() => setActive(index)}
            onClick={() => void add(list, undefined)}
          >
            <span className="list-choice-mark" aria-hidden="true">{memberOf.has(list.id) ? "✓" : ""}</span>
            <span><strong>{list.name}</strong><small>{list.node_count} {list.node_count === 1 ? "item" : "items"}</small></span>
            {memberOf.has(list.id) && <em>on list</em>}
          </button>
        ))}
        {lists === null && <p>Loading lists…</p>}
        {lists !== null && ranked.length === 0 && <p>{query.trim() === "" ? "No lists yet. Type a name and press ctrl+↵." : `No list matches “${query.trim()}”. Press ctrl+↵ to create it.`}</p>}
      </div>
      {problem !== null && <p className="list-dialog-problem" role="alert">{problem}</p>}
    </DialogShell>
  );
}
