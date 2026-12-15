import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { recordHistory } from "../hooks/useHistoryCapture";
import { api } from "../lib/api";
import { LISTS_CHANGED_EVENT, LIST_COMMAND_EVENT } from "../lib/listEvents";
import {
  SEQUENCE_TIMEOUT_MS,
  describeEdge,
  manualOrder,
  moveRelative,
  moveSelection,
  nextReadingStatus,
  sameOrder,
  selectionAfterRemoval,
  stepAmongRows,
  stepSequence,
  topicChange,
} from "../lib/listKeys";
import type { AppCommand } from "../lib/listRoute";
import {
  INITIAL_VIEW_STATE,
  foldKeyAt,
  foldKeys,
  groupKeyOf,
  nodeIdOf,
  reorderBlockReason,
  sequenceModel,
  type ListViewState,
} from "../lib/listViewModel";
import {
  LIST_VIEWS,
  SORT_LABELS,
  countsLabel,
  foldCloseAll,
  foldOpen,
  foldOpenAll,
  foldClose,
  foldToggle,
  listModel,
  nextSort,
  nextView,
  nodeTitle,
  progressStrip,
  pruneFolds,
  type ListModel,
  type ListViewId,
  type ModelNode,
} from "../lib/listViews";
import { paperOfWork, type LibraryPaper } from "../lib/library";
import { useListDetail } from "../lib/useListDetail";
import type { CopyId, ListId, NewListNode, WorkId } from "../types";
import { InlineInput } from "./InlineInput";
import { AddByNameDialog, ChoiceDialog, ReferencesDialog, type Choice, type ReferenceDirection } from "./ListDialogs";
import { ListWorkPanel } from "./ListWorkPanel";
import { viewDef } from "./ListViews";
import "./ListPage.css";

const PAGE_ROWS = 10;
const MESSAGE_MILLISECONDS = 4000;

type ListPageProps = {
  list: ListId;
  view: ListViewId;
  keyboardEnabled: boolean;
  papers: readonly LibraryPaper[];
  onView: (view: ListViewId) => void;
  onBack: () => void;
  onOpenCopy: (copy: CopyId) => void;
};

type Dialog =
  | { kind: "add" }
  | { kind: "references"; nodeId: string; workId: WorkId; title: string }
  | { kind: "topics"; nodeId: string }
  | { kind: "edges"; nodeId: string };

type Mode = "normal" | "filter" | "topic";

function isEditable(target: EventTarget | null): boolean {
  return target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement
    || target instanceof HTMLSelectElement || (target instanceof HTMLElement && target.isContentEditable);
}

const titleOfNode = (node: ModelNode | undefined): string => nodeTitle(node);

/** The node a cursor id stands on. */
function nodeAt(model: ListModel | null, cursor: string | null): ModelNode | null {
  const id = nodeIdOf(cursor);
  if (model === null || id === null) return null;
  return model.nodes.find((node) => node.id === id) ?? null;
}

/** `#list=<id>`: one list in one of five views, with its progress strip and keys. */
export function ListPage({ list, view, keyboardEnabled, papers, onView, onBack, onOpenCopy }: ListPageProps) {
  const { detail: raw, loaded, message, clearMessage, actions } = useListDetail(list);
  const detail = useMemo(() => raw === null ? null : listModel(raw), [raw]);
  const [rawViewState, setViewState] = useState<ListViewState>(INITIAL_VIEW_STATE);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [mode, setMode] = useState<Mode>("normal");
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [panelNodeId, setPanelNodeId] = useState<string | null>(null);
  const [editingNoteId, setEditingNoteId] = useState<string | null>(null);
  const [tagColors, setTagColors] = useState<Record<string, string>>({});
  const pending = useRef("");
  const pendingTimer = useRef<number | null>(null);
  const filterRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const controller = new AbortController();
    api.tags(controller.signal).then((found) => {
      setTagColors(Object.fromEntries(found.map((tag) => [tag.name.toLowerCase(), tag.color])));
    }).catch(() => {
      // Topics simply keep the default color.
    });
    return () => controller.abort();
  }, []);

  useEffect(() => { recordHistory({ kind: "list_opened", list }); }, [list]);

  const { reload } = actions;
  useEffect(() => {
    const onChanged = (): void => { void reload(); };
    window.addEventListener(LISTS_CHANGED_EVENT, onChanged);
    return () => window.removeEventListener(LISTS_CHANGED_EVENT, onChanged);
  }, [reload]);

  useEffect(() => {
    if (message === null) return;
    const timer = window.setTimeout(clearMessage, MESSAGE_MILLISECONDS);
    return () => window.clearTimeout(timer);
  }, [clearMessage, message]);

  // Folds of topics that were deleted are forgotten.
  const viewState = useMemo<ListViewState>(
    () => (detail === null ? rawViewState : { ...rawViewState, folded: pruneFolds(rawViewState.folded, detail) }),
    [detail, rawViewState],
  );
  const def = viewDef(view);
  const ids = useMemo(() => (detail === null ? [] : def.order(detail, viewState)), [def, detail, viewState]);
  const cursor = selectedId !== null && ids.includes(selectedId) ? selectedId : (ids[0] ?? null);
  const node = nodeAt(detail, cursor);
  const titleOf = useCallback((nodeId: string): string => titleOfNode(detail?.nodes.find((entry) => entry.id === nodeId)), [detail]);

  useEffect(() => {
    if (cursor === null) return;
    document.querySelector(`.list-page [data-node-id="${CSS.escape(cursor)}"], .list-page [data-group-key="${CSS.escape(groupKeyOf(cursor) ?? "")}"]`)
      ?.scrollIntoView({ block: "nearest" });
  }, [cursor]);

  const notify = actions.notify;
  const patchView = useCallback((patch: Partial<ListViewState>): void => setViewState((state) => ({ ...state, ...patch })), []);

  const clearPending = useCallback((): void => {
    pending.current = "";
    if (pendingTimer.current !== null) window.clearTimeout(pendingTimer.current);
    pendingTimer.current = null;
  }, []);
  useEffect(() => clearPending, [clearPending]);

  // ---- Operations ------------------------------------------------------------------------

  const existingWorkIds = useMemo(
    () => new Set((raw?.nodes ?? []).flatMap((entry) => (entry.work === null ? [] : [entry.work.id]))),
    [raw],
  );

  const addByName = useCallback(async (add: NewListNode): Promise<void> => {
    setDialog(null);
    const added = await actions.addNode(add);
    if (added === null) return;
    setSelectedId(String(added.id));
    patchView({ filter: "" });
    const name = added.work?.title ?? added.label ?? "Untitled";
    notify(added.kind === "work" ? `Added “${name}”.` : `Added the ${added.kind} “${name}”.`);
  }, [actions, notify, patchView]);

  const addReferences = useCallback(async (workIds: WorkId[], direction: ReferenceDirection): Promise<void> => {
    setDialog(null);
    const added = await actions.addNodes(workIds.map((work): NewListNode => ({ kind: "work", work })));
    notify(`Added ${added} ${added === 1 ? "paper" : "papers"} from ${direction === "references" ? "the references" : "the cited-by list"}.`);
  }, [actions, notify]);

  const removeSelected = useCallback(async (): Promise<void> => {
    if (node === null) return;
    const next = selectionAfterRemoval(ids, cursor ?? node.id);
    const title = titleOfNode(node);
    if (!await actions.remove(node.id)) return;
    if (viewState.cutId === node.id) patchView({ cutId: null });
    if (panelNodeId === node.id) setPanelNodeId(null);
    setSelectedId(next);
    notify(`Removed “${title}”. Press u to undo.`);
  }, [actions, cursor, ids, node, notify, panelNodeId, patchView, viewState.cutId]);

  const cycleStatus = useCallback((): void => {
    if (node === null || detail === null) return;
    if (node.workId === null) {
      notify(node.kind === "claim" ? "A claim has no reading status." : "Topics have no reading status.");
      return;
    }
    void actions.setStatus(node.workId, nextReadingStatus(node.status));
  }, [actions, detail, node, notify]);

  const saveNote = useCallback((nodeId: string, note: string): void => {
    setEditingNoteId(null);
    const trimmed = note.trim();
    const current = detail?.nodes.find((entry) => entry.id === nodeId)?.note ?? "";
    if (trimmed === current) return;
    void actions.setNote(nodeId, trimmed === "" ? null : trimmed);
  }, [actions, detail]);

  const reorderBlocked = (): boolean => {
    if (view !== 1) {
      notify("Reordering is in the Sequence view (1).");
      return true;
    }
    const reason = reorderBlockReason(viewState);
    if (reason !== null) notify(reason);
    return reason !== null;
  };

  const putCut = (where: "before" | "after"): void => {
    if (detail === null || reorderBlocked()) return;
    if (viewState.cutId === null) {
      notify("Nothing is cut. Press dd on a row first.");
      return;
    }
    const target = node?.id ?? null;
    if (target === null) return;
    if (target === viewState.cutId) {
      notify("Move to another row, then put.");
      return;
    }
    const current = manualOrder(detail.nodes);
    const next = moveRelative(current, viewState.cutId, target, where);
    patchView({ cutId: null });
    if (!sameOrder(current, next)) void actions.reorder(next);
  };

  const stepRow = (delta: -1 | 1): void => {
    if (detail === null || node === null || reorderBlocked()) return;
    const rows = sequenceModel(detail, viewState).rows.map((row) => row.id);
    const current = manualOrder(detail.nodes);
    const next = stepAmongRows(current, rows, node.id, delta);
    if (!sameOrder(current, next)) void actions.reorder(next);
  };

  const openCursor = (target: string): void => {
    if (detail === null) return;
    const key = groupKeyOf(target);
    if (key !== null) {
      patchView({ folded: foldToggle(viewState.folded, key) });
      return;
    }
    const opened = detail.nodes.find((entry) => entry.id === target);
    if (opened === undefined) return;
    if (opened.kind === "topic") {
      if (view === 2) patchView({ folded: foldToggle(viewState.folded, opened.id) });
      return;
    }
    const paper = opened.work === null ? undefined : paperOfWork(papers, opened.work.id);
    if (paper !== undefined) {
      onOpenCopy(paper.copy.id);
      return;
    }
    setPanelNodeId((now) => now === opened.id ? null : opened.id);
  };

  const changeTopics = async (nodeId: string, wanted: string[]): Promise<void> => {
    setDialog(null);
    if (detail === null) return;
    const current = detail.edges.filter((edge) => edge.kind === "covers" && edge.to === nodeId).map((edge) => edge.from);
    const change = topicChange(current, wanted);
    for (const from of change.add) if (!await actions.addEdge({ from, to: nodeId, kind: "covers" })) return;
    for (const from of change.remove) if (!await actions.removeEdge({ from, to: nodeId, kind: "covers" })) return;
    if (change.add.length + change.remove.length > 0) notify("Topics updated.");
  };

  const drawEdge = async (): Promise<void> => {
    const from = viewState.edgeFrom;
    patchView({ edgeFrom: null });
    if (from === null || node === null) return;
    if (from === node.id) {
      notify("A paper cannot be its own prerequisite. Move to another row.");
      return;
    }
    if (node.kind === "claim") {
      notify("A claim cannot take part in an edge until it is matched to a paper.");
      return;
    }
    if (await actions.addEdge({ from, to: node.id, kind: "prerequisite" })) {
      notify(`“${titleOf(from)}” is now a prerequisite of “${titleOfNode(node)}”.`);
    }
  };

  const addTopic = async (label: string): Promise<void> => {
    setMode("normal");
    const trimmed = label.trim();
    if (trimmed === "" || detail === null) return;
    const anchor = node?.id ?? null;
    const added = await actions.addNode({ kind: "topic", label: trimmed });
    if (added === null) return;
    const addedId = String(added.id);
    if (anchor !== null && addedId !== anchor) {
      // Put the new topic right below the node it was made from.
      const without = manualOrder(detail.nodes).filter((id) => id !== addedId);
      const next = moveRelative([...without, addedId], addedId, anchor, "after");
      await actions.reorder(next);
    }
    notify(`Added topic “${trimmed}”. Press T on a paper to file it there.`);
  };

  // ---- Colon commands sent by App ------------------------------------------------------------

  const commandRef = useRef<(command: AppCommand) => void>(() => undefined);
  useEffect(() => {
    commandRef.current = (command) => {
      if (command.kind === "order") {
        void actions.orderBy(command.strategy).then(() => notify(`Order written: ${command.strategy}.`));
      } else if (command.kind === "read-status") {
        if (node?.workId == null) {
          notify("Select a paper first.");
          return;
        }
        void actions.setStatus(node.workId, command.status);
      }
    };
  });
  useEffect(() => {
    const onCommand = (event: Event): void => {
      if (event instanceof CustomEvent) commandRef.current(event.detail as AppCommand);
    };
    window.addEventListener(LIST_COMMAND_EVENT, onCommand);
    return () => window.removeEventListener(LIST_COMMAND_EVENT, onCommand);
  }, []);

  // ---- Keys ----------------------------------------------------------------------------------

  const keysEnabled = keyboardEnabled && dialog === null && mode === "normal" && editingNoteId === null;
  const handle = useRef<(event: KeyboardEvent) => void>(() => undefined);
  useEffect(() => {
    handle.current = (event) => {
      if (event.defaultPrevented || event.isComposing || event.metaKey || event.altKey || isEditable(event.target) || detail === null) return;
      const key = event.key;
      const consume = (): void => event.preventDefault();
      const move = (delta: number): void => {
        consume();
        setSelectedId(moveSelection(ids, cursor, delta));
      };
      if (event.ctrlKey) {
        if (key === "d") move(PAGE_ROWS);
        else if (key === "u") move(-PAGE_ROWS);
        return;
      }
      if (key === "Escape" || key === "q") {
        consume();
        clearPending();
        if (panelNodeId !== null) setPanelNodeId(null);
        else if (viewState.edgeFrom !== null) patchView({ edgeFrom: null });
        else if (viewState.cutId !== null) patchView({ cutId: null });
        else if (viewState.filter !== "") patchView({ filter: "" });
        else onBack();
        return;
      }
      // Sequences first: g, d and z wait for a second key.
      if (view === 1 || view === 2 || pending.current !== "" || key === "g") {
        const step = stepSequence(pending.current, key);
        if (step.consumed) {
          consume();
          clearPending();
          if (step.pending !== "") {
            pending.current = step.pending;
            pendingTimer.current = window.setTimeout(clearPending, SEQUENCE_TIMEOUT_MS);
            return;
          }
          switch (step.action) {
            case "top": setSelectedId(ids[0] ?? null); break;
            case "cut": {
              if (view !== 1 || node === null || node.kind === "topic") {
                notify("Cut works on a paper row in the Sequence view.");
                break;
              }
              if (reorderBlocked()) break;
              patchView({ cutId: node.id });
              notify(`Cut “${titleOfNode(node)}”. Move to a row, then p (below) or P (above).`);
              break;
            }
            case "group-toggle":
              if (view !== 1) { notify("Grouping is in the Sequence view (1)."); break; }
              patchView({ grouped: !viewState.grouped });
              break;
            case "fold-open":
            case "fold-close":
            case "fold-toggle": {
              const foldKey = foldKeyAt(detail, viewState, view, cursor);
              if (foldKey === null) { notify(view === 1 ? "Group by topic first (zg)." : "Folds are for topics."); break; }
              const change = step.action === "fold-open" ? foldOpen : step.action === "fold-close" ? foldClose : foldToggle;
              patchView({ folded: change(viewState.folded, foldKey) });
              break;
            }
            case "fold-open-all": patchView({ folded: foldOpenAll() }); break;
            case "fold-close-all": patchView({ folded: foldCloseAll(foldKeys(detail, viewState, view)) }); break;
            case null: break;
          }
          return;
        }
      }
      if (key >= "1" && key <= "5") {
        consume();
        onView(Number(key) as ListViewId);
        return;
      }
      switch (key) {
        case "v": consume(); onView(nextView(view)); return;
        case "L": consume(); onView(4); return;
        case "j":
        case "ArrowDown": move(1); return;
        case "k":
        case "ArrowUp": move(-1); return;
        case "G": consume(); setSelectedId(ids.at(-1) ?? null); return;
        case "Enter":
        case "o":
          if (viewState.edgeFrom !== null) {
            consume();
            void drawEdge();
          } else if (cursor !== null) {
            consume();
            openCursor(cursor);
          }
          return;
        case "u":
          consume();
          void actions.undo().then((restored) => notify(restored ? "Put back." : "Nothing to undo."));
          return;
        case "r": consume(); cycleStatus(); return;
        case "e":
          consume();
          if (node === null || node.kind === "topic") notify("Select a paper to edit its note.");
          else setEditingNoteId(node.id);
          return;
        case "J": consume(); stepRow(1); return;
        case "K": consume(); stepRow(-1); return;
        case "p": consume(); putCut("after"); return;
        case "P": consume(); putCut("before"); return;
        case "s":
          consume();
          if (view !== 1) { notify("Sorting is in the Sequence view (1)."); return; }
          patchView({ sort: nextSort(viewState.sort) });
          return;
        case "S":
          consume();
          if (view !== 1) { notify("Sorting is in the Sequence view (1)."); return; }
          patchView({ reverse: !viewState.reverse });
          return;
        case "/":
          consume();
          if (view !== 1) { notify("The filter is in the Sequence view (1)."); return; }
          setMode("filter");
          return;
        case "O": consume(); setMode("topic"); return;
        case "T":
          consume();
          if (node?.kind !== "work") notify("Select a paper to file under topics.");
          else setDialog({ kind: "topics", nodeId: node.id });
          return;
        case "E":
          consume();
          if (node === null || node.kind === "claim") notify("Select a paper or topic to draw an edge from.");
          else {
            patchView({ edgeFrom: node.id });
            notify("Move to the paper that comes after it, then press Enter. Esc cancels.");
          }
          return;
        case "X":
          consume();
          if (node === null) notify("Select a row first.");
          else setDialog({ kind: "edges", nodeId: node.id });
          return;
        case "A":
          consume();
          if (node?.kind !== "work" || node.work === null) notify("Select a paper to list its references.");
          else setDialog({ kind: "references", nodeId: node.id, workId: node.work.id, title: titleOfNode(node) });
          return;
        case "a":
          consume();
          setDialog({ kind: "add" });
          return;
        case "x":
          consume();
          void removeSelected();
          return;
      }
    };
  });
  useEffect(() => {
    if (!keysEnabled) return;
    const onKey = (event: KeyboardEvent): void => handle.current(event);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [keysEnabled]);

  // ---- Render --------------------------------------------------------------------------------

  if (!loaded) {
    return <section className="list-page" aria-label="Reading list"><div className="list-empty"><p>Loading the list…</p></div></section>;
  }
  if (detail === null) {
    return <section className="list-page" aria-label="Reading list">
      <div className="list-empty">
        <p>{message?.text ?? "This list could not be loaded."}</p>
        <button type="button" className="list-back" onClick={onBack}>Back to lists <kbd>q</kbd></button>
      </div>
    </section>;
  }

  const strip = progressStrip(detail);
  const View = def.component;
  const panelNode = nodeAt(detail, panelNodeId);
  const targetPaper = node?.work == null ? undefined : paperOfWork(papers, node.work.id)?.copy.id;
  const edgeTarget = viewState.edgeFrom === null ? null : titleOf(viewState.edgeFrom);
  const noteNode = editingNoteId !== null && view !== 1 ? detail.nodes.find((entry) => entry.id === editingNoteId) : undefined;

  let dialogNode: ModelNode | null = null;
  if (dialog !== null && dialog.kind !== "add" && dialog.kind !== "references") {
    dialogNode = detail.nodes.find((entry) => entry.id === dialog.nodeId) ?? null;
  }

  return <section
    className="list-page"
    aria-label={`Reading list: ${detail.name}`}
    data-list-id={list}
    data-view={view}
    data-list-target-work={node?.workId ?? undefined}
    data-list-target-paper={targetPaper}
  >
    <header className="list-head">
      <button type="button" className="list-back" onClick={onBack} title="All lists (q)">‹ Lists <kbd>q</kbd></button>
      <h1>{detail.name}</h1>
      <p className="home-counts" role="status">
        <strong>{strip.total.read + strip.total.reading + strip.total.unread}</strong> papers<span aria-hidden="true"> / </span>{countsLabel(strip.total)}
      </p>
    </header>
    {raw?.list.description != null && <p className="list-description">{raw.list.description}</p>}

    <nav className="home-filters list-views" aria-label="List views">
      {LIST_VIEWS.map((entry) => <button
        key={entry.id}
        type="button"
        aria-pressed={entry.id === view}
        onClick={() => onView(entry.id)}
      ><kbd>{entry.id}</kbd> {entry.name}</button>)}
    </nav>

    {strip.topics.length > 0 && <ul className="list-progress" aria-label="Progress by topic">
      {strip.topics.map((topic) => {
        const color = tagColors[topic.label.toLowerCase()];
        return <li key={topic.id} style={color === undefined ? undefined : { borderColor: color }}>
          <span>{topic.label}</span>
          <span className="list-progress-counts">●{topic.counts.read} ◐{topic.counts.reading} ○{topic.counts.unread}</span>
        </li>;
      })}
    </ul>}

    {view === 1 && <div className="list-toolbar">
      <span>sort <strong>{SORT_LABELS[viewState.sort]}{viewState.reverse ? " (reversed)" : ""}</strong>{viewState.sort === "manual" ? "" : " · view only"}</span>
      {viewState.grouped && <span>grouped by topic</span>}
      {mode === "filter"
        ? <input
          ref={filterRef}
          className="list-filter"
          aria-label="Filter the list"
          autoFocus
          value={viewState.filter}
          placeholder="Filter by title, author, topic, note"
          onChange={(event) => patchView({ filter: event.target.value })}
          onBlur={() => setMode("normal")}
          onKeyDown={(event) => {
            if (event.nativeEvent.isComposing) return;
            if (event.key === "Enter" || event.key === "Escape") {
              event.preventDefault();
              event.stopPropagation();
              if (event.key === "Escape") patchView({ filter: "" });
              setMode("normal");
            }
          }}
        />
        : viewState.filter !== "" && <span>filter <strong>{viewState.filter}</strong> <kbd>esc</kbd> clears</span>}
    </div>}

    {message !== null && <p className={`list-message ${message.kind === "error" ? "is-error" : ""}`} role={message.kind === "error" ? "alert" : "status"}>{message.text}</p>}

    {mode === "topic" && <div className="list-topic-input">
      <span>New topic</span>
      <InlineInput label="New topic" className="list-row-input" initial="" maxLength={80} placeholder="Topic name" onSave={(value) => void addTopic(value)} onCancel={() => setMode("normal")} />
    </div>}

    {noteNode !== undefined && <div className="list-topic-input">
      <span>Note on “{titleOfNode(noteNode)}”</span>
      <InlineInput label="Note" className="list-row-input" initial={noteNode.note ?? ""} placeholder="Why is this on the list?" onSave={(value) => saveNote(noteNode.id, value)} onCancel={() => setEditingNoteId(null)} />
    </div>}

    <div className={`list-body ${panelNode !== null ? "has-panel" : ""}`}>
      <div className="list-view" data-view-name={def.name}>
        <View
          model={detail}
          selectedId={cursor}
          onSelect={setSelectedId}
          onOpen={openCursor}
          actions={actions}
          keyboardEnabled={keysEnabled}
          viewState={viewState}
          tagColors={tagColors}
          editingNoteId={view === 1 ? editingNoteId : null}
          onSaveNote={saveNote}
          onCancelNote={() => setEditingNoteId(null)}
        />
      </div>
      {panelNode !== null && <ListWorkPanel node={panelNode} onClose={() => setPanelNodeId(null)} />}
    </div>

    <footer className="list-status" aria-label="Keys">
      {edgeTarget !== null
        ? <span className="list-status-mode">“{edgeTarget}” is a prerequisite of “{node === null ? "…" : titleOfNode(node)}” <kbd>↵</kbd> confirm <kbd>esc</kbd> cancel</span>
        : viewState.cutId !== null
          ? <span className="list-status-mode">Cut “{titleOf(viewState.cutId)}” <kbd>p</kbd> below <kbd>P</kbd> above <kbd>esc</kbd> cancel</span>
          : <>
            <span><kbd>j/k</kbd> move</span>
            <span><kbd>1-5</kbd>/<kbd>v</kbd> views</span>
            <span><kbd>↵</kbd> open</span>
            <span><kbd>a</kbd> add</span>
            <span><kbd>A</kbd> refs</span>
            <span><kbd>r</kbd> status</span>
            <span><kbd>e</kbd> note</span>
            <span><kbd>x</kbd>/<kbd>u</kbd> remove/undo</span>
            <span><kbd>dd</kbd><kbd>p</kbd> reorder</span>
            <span><kbd>E</kbd> edge</span>
            <span><kbd>T</kbd>/<kbd>O</kbd> topics</span>
          </>}
    </footer>

    {dialog?.kind === "add" && <AddByNameDialog existingWorkIds={existingWorkIds} onAdd={(add) => void addByName(add)} onClose={() => setDialog(null)} />}
    {dialog?.kind === "references" && <ReferencesDialog
      workId={dialog.workId}
      title={dialog.title}
      existingWorkIds={existingWorkIds}
      onAdd={(workIds, direction) => void addReferences(workIds, direction)}
      onClose={() => setDialog(null)}
    />}
    {dialog?.kind === "topics" && dialogNode !== null && <ChoiceDialog
      eyebrow={titleOfNode(dialogNode)}
      title="File under topics"
      multiple
      confirmLabel="apply"
      emptyText="This list has no topics. Press O to add one."
      choices={detail.nodes
        .filter((entry) => entry.kind === "topic")
        .sort((a, b) => a.position - b.position)
        .map((topic): Choice => ({
          id: topic.id,
          label: topic.label ?? "Topic",
          checked: detail.edges.some((edge) => edge.kind === "covers" && edge.from === topic.id && edge.to === dialogNode.id),
        }))}
      onConfirm={(wanted) => void changeTopics(dialogNode.id, wanted)}
      onClose={() => setDialog(null)}
    />}
    {dialog?.kind === "edges" && dialogNode !== null && <ChoiceDialog
      eyebrow={titleOfNode(dialogNode)}
      title="Remove an edge"
      multiple={false}
      confirmLabel="remove"
      emptyText="This item has no edges."
      choices={detail.edges
        .filter((edge) => edge.from === dialogNode.id || edge.to === dialogNode.id)
        .map((edge): Choice => ({
          id: `${edge.from}|${edge.to}|${edge.kind}`,
          label: describeEdge(edge, dialogNode.id, titleOf),
        }))}
      onConfirm={([chosen]) => {
        setDialog(null);
        const edge = detail.edges.find((entry) => `${entry.from}|${entry.to}|${entry.kind}` === chosen);
        if (edge !== undefined) void actions.removeEdge({ from: edge.from, to: edge.to, kind: edge.kind }).then((done) => { if (done) notify("Edge removed."); });
      }}
      onClose={() => setDialog(null)}
    />}
  </section>;
}
