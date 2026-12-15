import { useEffect, useRef, useState } from "react";

import { ApiError, api } from "../lib/api";
import { dialogDirection, useDialogKeys } from "../lib/dialogKeys";
import { announceListsChanged, type PickerTarget } from "../lib/listEvents";
import { listErrorMessage } from "../lib/listKeys";
import { restoreRemovedNode, type RemovedNode } from "../lib/useListDetail";
import type { ListId, ListSummary } from "../types";
import { DialogShell } from "./ListDialogShell";

type Undo = { list: ListId; name: string; removed: RemovedNode };

function failureMessage(reason: unknown, fallback: string): string {
  if (reason instanceof ApiError) return listErrorMessage({ message: reason.message, code: reason.code });
  return reason instanceof Error ? reason.message : fallback;
}

/** `M`: the lists a work is on. `↵` opens one, `x` takes the work off it, `u` undoes. */
export function ListMembership(props: {
  target: PickerTarget;
  onClose: () => void;
  onOpenList: (list: ListId) => void;
}) {
  const { target, onClose, onOpenList } = props;
  const [lists, setLists] = useState<ListSummary[] | null>(null);
  const [active, setActive] = useState(0);
  const [message, setMessage] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [reloads, setReloads] = useState(0);
  const undo = useRef<Undo | null>(null);
  const busy = useRef(false);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);

  useEffect(() => {
    const controller = new AbortController();
    api.workLists(target.work, controller.signal).then(setLists).catch((reason: unknown) => {
      if (controller.signal.aborted) return;
      setLists([]);
      setProblem(failureMessage(reason, "Could not load the lists."));
    });
    return () => controller.abort();
  }, [reloads, target.work]);

  const rows = lists ?? [];
  const last = Math.max(0, rows.length - 1);
  const at = Math.min(active, last);

  useEffect(() => {
    itemRefs.current[at]?.scrollIntoView({ block: "nearest" });
  }, [at]);

  const remove = async (list: ListSummary): Promise<void> => {
    busy.current = true;
    setProblem(null);
    try {
      const detail = await api.list(list.id);
      const node = detail.nodes.find((entry) => entry.work?.id === target.work);
      if (node === undefined) throw new Error(`Not on “${list.name}” any more.`);
      const edges = detail.edges.filter((edge) => edge.from === node.id || edge.to === node.id);
      await api.removeListNode(list.id, node.id);
      undo.current = { list: list.id, name: list.name, removed: { node, edges } };
      setMessage(`Removed from “${list.name}”. Press u to undo.`);
      setLists((current) => current?.filter((entry) => entry.id !== list.id) ?? current);
      announceListsChanged();
    } catch (reason: unknown) {
      setProblem(failureMessage(reason, "Could not remove."));
    } finally {
      busy.current = false;
    }
  };

  const restore = async (): Promise<void> => {
    const pending = undo.current;
    if (pending === null) {
      setMessage("Nothing to undo.");
      return;
    }
    busy.current = true;
    setProblem(null);
    try {
      await restoreRemovedNode(pending.list, pending.removed);
      undo.current = null;
      setMessage(`Put back on “${pending.name}”.`);
      setReloads((count) => count + 1);
      announceListsChanged();
    } catch (reason: unknown) {
      setProblem(failureMessage(reason, "Could not undo."));
    } finally {
      busy.current = false;
    }
  };

  useDialogKeys((event) => {
    if (event.key === "Escape" || event.key === "q" || event.key === "M") {
      onClose();
      return true;
    }
    if (busy.current) return true;
    const move = dialogDirection(event);
    if (move !== null) {
      setActive((index) => Math.max(0, Math.min(last, index + move)));
      return true;
    }
    const current = rows[at];
    if (event.key === "Enter" && current !== undefined) {
      onOpenList(current.id);
      return true;
    }
    if (event.key === "x" && current !== undefined) {
      void remove(current);
      return true;
    }
    if (event.key === "u") {
      void restore();
      return true;
    }
    return false;
  });

  const label = target.title.length > 70 ? `${target.title.slice(0, 69)}…` : target.title;
  return (
    <DialogShell
      eyebrow={label}
      title="On these lists"
      hint="M"
      onClose={onClose}
      footer={<>
        <span><kbd>j/k</kbd> move</span>
        <span><kbd>↵</kbd> open</span>
        <span><kbd>x</kbd> remove</span>
        <span><kbd>u</kbd> undo</span>
        <span><kbd>esc</kbd> close</span>
      </>}
    >
      <div className="switcher-results" role="listbox">
        {rows.map((list, index) => (
          <button
            key={list.id}
            ref={(node) => { itemRefs.current[index] = node; }}
            type="button"
            role="option"
            aria-selected={index === at}
            className={index === at ? "is-active" : ""}
            tabIndex={-1}
            onMouseEnter={() => setActive(index)}
            onClick={() => onOpenList(list.id)}
          >
            <span className="list-choice-mark" aria-hidden="true" />
            <span><strong>{list.name}</strong><small>{list.description ?? `${list.node_count} items`}</small></span>
            {list.archived_at !== null && <em>archived</em>}
          </button>
        ))}
        {lists === null && <p>Loading…</p>}
        {lists !== null && rows.length === 0 && <p>Not on any list. Press Esc, then Y to add it to one.</p>}
      </div>
      {(message !== null || problem !== null) && (
        <p className={problem === null ? "list-dialog-note" : "list-dialog-problem"} role={problem === null ? "status" : "alert"}>{problem ?? message}</p>
      )}
    </DialogShell>
  );
}
