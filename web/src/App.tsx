import { flushSync } from "react-dom";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from "react";

import { AbstractView } from "./components/AbstractView";
import { CitationGraph } from "./components/CitationGraph";
import { CommandMenu } from "./components/CommandMenu";
import { GlossaryView } from "./components/GlossPanel";
import { HelpOverlay } from "./components/HelpOverlay";
import { HistoryPage } from "./components/HistoryPage";
import { HomePage } from "./components/HomePage";
import { NotesPanel } from "./components/NotesPanel";
import { PageGrid } from "./components/PageGrid";
import { PaperSwitcher } from "./components/PaperSwitcher";
import { PdfReader } from "./components/PdfReader";
import { PlainText } from "./components/PlainText";
import { SectionFocus } from "./components/SectionFocus";
import { FieldsAbsent, OutlineView, SegmentationToggle, UnitIndex } from "./components/UnitAtlas";
import { useGlobalKeys } from "./hooks/useGlobalKeys";
import { useHistoryCapture } from "./hooks/useHistoryCapture";
import { useTabPhase } from "./hooks/useTabPhase";
import { api } from "./lib/api";
import { loadCopyIndex, peekCopyIndex } from "./lib/copyIndex";
import { copyFromHash, libraryPapers, paperOfCopy, type LibraryPaper } from "./lib/library";
import { handleNotesPaneKey } from "./lib/notesPaneKeys";
import { fieldsPending, outlineOf, unitOfEntry, unitsOf, unitsOnPage } from "./lib/modelFields";
import { overlappingHighlights, type WordRange } from "./lib/pageIndex";
import type { ReadingIndex } from "./lib/readingIndex";
import type { CopyDetail, CopyFields, CopyId, Highlight, ReadingStatus, Section, WorkDetail } from "./types";

type ViewMode = "abstract" | "overview" | "glossary" | "text" | "graph";
type TextMode = "pdf" | "plain";
type Route = "home" | "history";

const VIEW_ORDER: ViewMode[] = ["abstract", "overview", "glossary", "text", "graph"];
const VIEW_STORAGE_KEY = "lysilogy.reader-view";
/** How often the reader checks on model fields while a model works on the paper. */
const FIELDS_POLL_MS = 10_000;

/** What the reader shows of the open copy, loaded together. */
type Opened = { copy: CopyDetail; work: WorkDetail | null };

function isEditableTarget(target: EventTarget | null): boolean {
  return (
    target instanceof HTMLInputElement ||
    target instanceof HTMLTextAreaElement ||
    target instanceof HTMLSelectElement ||
    (target instanceof HTMLElement && target.isContentEditable)
  );
}

function focusReaderPane(): void {
  const reader = document.querySelector<HTMLElement>(".main-stage .pdf-reader")
    ?? document.querySelector<HTMLElement>(".source-page-open[tabindex='0']")
    ?? document.querySelector<HTMLElement>(".main-stage");
  reader?.focus({ preventScroll: true });
}

function initialView(): ViewMode {
  try {
    const stored = window.localStorage.getItem(VIEW_STORAGE_KEY);
    return VIEW_ORDER.includes(stored as ViewMode) ? stored as ViewMode : "abstract";
  } catch {
    return "abstract";
  }
}

function routeOf(hash: string): Route {
  return hash === "#history" ? "history" : "home";
}

/** Offer Esc or q to the PDF reader's local mode (search, selection, link hints); true when it took it. */
function quitLocalMode(): boolean {
  const node = document.querySelector('.pdf-reader[data-source-local-mode="true"], .pdf-reader[data-key-prefix="g"]');
  if (node === null) return false;
  let handled = false;
  flushSync(() => { handled = !node.dispatchEvent(new CustomEvent("source-quit", { cancelable: true })); });
  return handled;
}

function failure(reason: unknown, fallback: string): string {
  return reason instanceof Error ? reason.message : fallback;
}

export function App() {
  const [papers, setPapers] = useState<LibraryPaper[] | null>(null);
  const [selectedId, setSelectedId] = useState<CopyId | null>(() => copyFromHash(window.location.hash));
  const selectedIdRef = useRef(selectedId);
  useEffect(() => { selectedIdRef.current = selectedId; }, [selectedId]);
  const [route, setRoute] = useState<Route>(() => routeOf(window.location.hash));
  const [opened, setOpened] = useState<Opened | null>(null);
  const [index, setIndex] = useState<{ copy: CopyId; index: ReadingIndex } | null>(null);
  const [indexError, setIndexError] = useState<string | null>(null);
  const [highlights, setHighlights] = useState<{ copy: CopyId; items: Highlight[] }>({ copy: 0, items: [] });
  const [help, setHelp] = useState(false);
  const [preferredView, setView] = useState<ViewMode>(initialView);
  const [textMode, setTextMode] = useState<TextMode>("pdf");
  const [switcherOpen, setSwitcherOpen] = useState(false);
  const [commandOpen, setCommandOpen] = useState(false);
  const [homeQuery, setHomeQuery] = useState("");
  const [homeActiveId, setHomeActiveId] = useState<CopyId | null>(null);
  const [pdfPage, setPdfPage] = useState(1);
  const [pdfPages, setPdfPages] = useState(1);
  const [pdfZoom, setPdfZoom] = useState(1);
  const [pdfSpread, setPdfSpread] = useState(false);
  const [darkInk, setDarkInk] = useState(true);
  const [activePage, setActivePage] = useState(1);
  const [showModelHighlights, setShowModelHighlights] = useState(true);
  const [showUserHighlights, setShowUserHighlights] = useState(true);
  const [markMode, setMarkMode] = useState(false);
  const [fieldsState, setFields] = useState<{ copy: CopyId; fields: CopyFields } | null>(null);
  const [overviewMode, setOverviewMode] = useState<"units" | "outline">("units");
  const [focusUnit, setFocusUnit] = useState<number | null>(null);
  const [activeUnit, setActiveUnit] = useState(0);
  const [activeOutline, setActiveOutline] = useState(0);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [notesOpen, setNotesOpen] = useState(false);
  const [toolbarPinned, setToolbarPinned] = useState(false);
  const [toolbarPeek, setToolbarPeek] = useState(false);
  const [topbarHeight, setTopbarHeight] = useState(0);
  const topbarRef = useRef<HTMLElement>(null);
  const mainStageRef = useRef<HTMLElement>(null);
  const pendingSourceSearch = useRef(false);
  // `g r` swallows the second key, so the pending `g` must not open the glossary.
  const suppressGlossUntil = useRef(0);

  const home = selectedId === null;
  const paper = selectedId === null || papers === null ? undefined : paperOfCopy(papers, selectedId);
  const copyIndex = index !== null && index.copy === selectedId ? index.index : null;
  const copyHighlights = useMemo(() => highlights.copy === selectedId ? highlights.items : [], [highlights, selectedId]);
  const work = opened?.work ?? null;
  // A file with no work has no graph to show.
  const view: ViewMode = preferredView === "graph" && opened !== null && work === null ? "abstract" : preferredView;
  const title = work?.title ?? paper?.title ?? opened?.copy.path ?? "Paper";
  const fields = fieldsState !== null && fieldsState.copy === selectedId ? fieldsState.fields : null;

  useHistoryCapture({
    copy: selectedId,
    work: paper?.work?.id ?? opened?.copy.work ?? null,
    view: view === "text" ? textMode : view,
  });

  const openNotes = useCallback(() => setNotesOpen(true), []);
  const closeNotes = useCallback(() => {
    setNotesOpen(false);
    requestAnimationFrame(focusReaderPane);
  }, []);
  const requestNotesClose = useCallback((afterClose?: () => void): boolean => {
    const editor = document.querySelector(".notes-panel");
    if (editor === null) return false;
    return !editor.dispatchEvent(new CustomEvent("notes-close", { cancelable: true, detail: { afterClose } }));
  }, []);

  useEffect(() => {
    mainStageRef.current?.scrollTo({ top: 0 });
  }, [selectedId, textMode, view]);

  useEffect(() => {
    try {
      window.localStorage.setItem(VIEW_STORAGE_KEY, preferredView);
    } catch {
      // The reader remains usable when storage is unavailable.
    }
  }, [preferredView]);

  const refreshLibrary = useCallback(async (): Promise<LibraryPaper[]> => {
    const next = libraryPapers(await api.library());
    setPapers(next);
    return next;
  }, []);

  useEffect(() => {
    let cancelled = false;
    refreshLibrary().then((next) => {
      if (cancelled) return;
      const requested = selectedIdRef.current;
      if (requested !== null && paperOfCopy(next, requested) === undefined) {
        selectedIdRef.current = null;
        setSelectedId(null);
        window.history.replaceState(null, "", "#home");
        setError("This paper is no longer in the library.");
      }
    }).catch((reason: unknown) => {
      if (!cancelled) setError(failure(reason, "Could not load the library"));
    }).finally(() => {
      if (!cancelled) setLoading(false);
    });
    return () => { cancelled = true; };
  }, [refreshLibrary]);

  // The open copy: its record, its work, its highlights and its extracted text.
  useEffect(() => {
    if (selectedId === null) return;
    const copy = selectedId;
    const controller = new AbortController();
    api.copy(copy, controller.signal).then(async (detail) => {
      const detailWork = detail.work === null ? null : await api.work(detail.work, controller.signal);
      if (!controller.signal.aborted) setOpened({ copy: detail, work: detailWork });
    }).catch((reason: unknown) => {
      if (!controller.signal.aborted) setError(failure(reason, "Could not load the paper"));
    });
    api.highlights(copy, controller.signal).then((items) => {
      if (!controller.signal.aborted) setHighlights({ copy, items });
    }).catch((reason: unknown) => {
      if (!controller.signal.aborted) setError(failure(reason, "Could not load the highlights"));
    });
    const cached = peekCopyIndex(copy);
    if (cached !== null) window.queueMicrotask(() => setIndex({ copy, index: cached }));
    else {
      loadCopyIndex(copy).then((loaded) => {
        if (!controller.signal.aborted) setIndex({ copy, index: loaded });
      }).catch((reason: unknown) => {
        if (!controller.signal.aborted) setIndexError(failure(reason, "Could not load the extracted text"));
      });
    }
    return () => controller.abort();
  }, [selectedId]);

  // The open copy's model fields, checked again while a model works on them.
  const pending = fieldsPending(fields);
  const [fieldsRevision, setFieldsRevision] = useState(0);
  useEffect(() => {
    if (selectedId === null) return;
    const copy = selectedId;
    const controller = new AbortController();
    const load = (): void => {
      api.fields(copy, controller.signal).then((loaded) => {
        if (!controller.signal.aborted) setFields({ copy, fields: loaded });
      }).catch((reason: unknown) => {
        if (!controller.signal.aborted) setError(failure(reason, "Could not load the model fields"));
      });
    };
    load();
    const timer = pending ? window.setInterval(load, FIELDS_POLL_MS) : undefined;
    return () => { controller.abort(); window.clearInterval(timer); };
  }, [selectedId, pending, fieldsRevision]);

  const requestFields = useCallback((): void => {
    const copy = selectedIdRef.current;
    if (copy === null) return;
    api.requestFields(copy).then(() => {
      setNotice("Model fields requested; this paper updates when they arrive.");
      setFieldsRevision((value) => value + 1);
    }).catch((reason: unknown) => setError(failure(reason, "Could not request model fields")));
  }, []);

  useEffect(() => {
    if (!notesOpen) return;
    const onPaneKey = (event: KeyboardEvent): void => { handleNotesPaneKey(event); };
    window.addEventListener("keydown", onPaneKey, true);
    return () => window.removeEventListener("keydown", onPaneKey, true);
  }, [notesOpen]);

  const selectPaper = useCallback(
    function navigateToPaper(id: CopyId, updateHistory = true, page: number | null = null): void {
      if (id !== selectedIdRef.current && requestNotesClose(() => navigateToPaper(id, updateHistory, page))) return;
      if (id === selectedIdRef.current) {
        if (page !== null) { setPdfPage(page); setTextMode("pdf"); setView("text"); }
        return;
      }
      if (updateHistory) window.history.pushState(null, "", `#copy=${id}`);
      selectedIdRef.current = id;
      setHelp(false);
      setSwitcherOpen(false);
      setCommandOpen(false);
      setMarkMode(false);
      setFocusUnit(null);
      setActiveUnit(0);
      setActiveOutline(0);
      setActivePage(1);
      setPdfPage(page ?? 1);
      setView(page === null ? "abstract" : "text");
      setTextMode("pdf");
      setOpened(null);
      setIndexError(null);
      setSelectedId(id);
      setError(null);
    },
    [requestNotesClose],
  );

  const openHome = useCallback(function navigateHome(updateHistory = true, nextRoute: Route = "home"): void {
    if (requestNotesClose(() => navigateHome(updateHistory, nextRoute))) return;
    const hash = nextRoute === "history" ? "#history" : "#home";
    if (updateHistory && window.location.hash !== hash) window.history.pushState(null, "", hash);
    if (selectedIdRef.current !== null) setHomeActiveId(selectedIdRef.current);
    selectedIdRef.current = null;
    setSelectedId(null);
    setRoute(nextRoute);
    setOpened(null);
    setHelp(false);
    setSwitcherOpen(false);
    setCommandOpen(false);
    setMarkMode(false);
    setError(null);
  }, [requestNotesClose]);

  // `g r` opens the history. Registered before any reader surface mounts, so their own `g`
  // handling sees the keys second.
  const blockedRef = useRef(false);
  useEffect(() => {
    blockedRef.current = commandOpen || switcherOpen || help || notesOpen;
  });
  useEffect(() => {
    let pendingG = 0;
    const onKey = (event: KeyboardEvent): void => {
      if (event.defaultPrevented || event.isComposing || event.ctrlKey || event.metaKey || event.altKey) return;
      const target = event.target instanceof Element ? event.target : null;
      if (isEditableTarget(event.target) || target?.closest(".notes-panel") != null || blockedRef.current
        || document.querySelector('.pdf-reader[data-source-cursor="true"], .pdf-reader[data-source-visual="true"], .pdf-reader[data-source-local-mode="true"], .pdf-reader[data-link-hints="true"]') !== null) {
        pendingG = 0;
        return;
      }
      const now = Date.now();
      const afterG = pendingG !== 0 && now - pendingG < 600;
      pendingG = 0;
      if (afterG && event.key === "r") {
        event.preventDefault();
        event.stopImmediatePropagation();
        suppressGlossUntil.current = now + 900;
        openHome(true, "history");
        return;
      }
      // Not consumed: gg and the glossary prefix keep working. A bare g followed by r is ours.
      if (event.key === "g") pendingG = afterG ? 0 : now;
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [openHome]);

  useEffect(() => {
    const readRoute = (): void => {
      const id = copyFromHash(window.location.hash);
      const nextRoute = routeOf(window.location.hash);
      // Browsers emit both events for a single back/forward hash traversal.
      if (id === selectedIdRef.current) {
        setRoute(nextRoute);
        return;
      }
      const applyRoute = () => {
        if (id === null) openHome(false, nextRoute);
        else if (papers !== null && paperOfCopy(papers, id) === undefined) {
          openHome(false);
          window.history.replaceState(null, "", "#home");
          setError("This paper is no longer in the library.");
        } else selectPaper(id, false);
      };
      const requestedHash = window.location.hash;
      if (requestNotesClose(() => { window.history.replaceState(null, "", requestedHash); applyRoute(); })) {
        // Keep the visible paper and URL together while an unsaved note awaits a decision.
        window.history.replaceState(null, "", selectedIdRef.current === null ? "#home" : `#copy=${selectedIdRef.current}`);
        return;
      }
      applyRoute();
    };
    window.addEventListener("popstate", readRoute);
    window.addEventListener("hashchange", readRoute);
    return () => {
      window.removeEventListener("popstate", readRoute);
      window.removeEventListener("hashchange", readRoute);
    };
  }, [openHome, papers, requestNotesClose, selectPaper]);

  const selectFromSwitcher = useCallback((id: CopyId): void => {
    setSwitcherOpen(false);
    selectPaper(id);
  }, [selectPaper]);

  const openPage = useCallback((page: number): void => {
    setPdfPage(page);
    setHelp(false);
    setTextMode("pdf");
    setView("text");
  }, []);

  const openGlossary = useCallback((): void => {
    setHelp(false);
    setView("glossary");
  }, []);

  const cycleView = useCallback((delta: -1 | 1): void => {
    setHelp(false);
    const order = work === null ? VIEW_ORDER.filter((item) => item !== "graph") : VIEW_ORDER;
    const at = order.indexOf(view);
    const next = order[(at + delta + order.length) % order.length] ?? view;
    if (next === "text") setTextMode("pdf");
    setView(next);
  }, [view, work]);

  const movePaper = useCallback((delta: number): void => {
    if (papers === null || selectedId === null) return;
    const ids = papers.map((item) => item.copy.id);
    const at = ids.indexOf(selectedId);
    const nextId = ids[Math.max(0, Math.min(ids.length - 1, at + delta))];
    if (nextId !== undefined && at >= 0) selectPaper(nextId);
  }, [papers, selectPaper, selectedId]);

  const previous = useCallback((): void => {
    if (view === "text" && textMode === "pdf") setPdfPage((page) => Math.max(1, page - (pdfSpread ? 2 : 1)));
    else movePaper(-1);
  }, [movePaper, pdfSpread, textMode, view]);
  const next = useCallback((): void => {
    if (view === "text" && textMode === "pdf") setPdfPage((page) => Math.min(pdfPages, page + (pdfSpread ? 2 : 1)));
    else movePaper(1);
  }, [movePaper, pdfPages, pdfSpread, textMode, view]);

  const scrollStage = useCallback((delta: number): void => {
    mainStageRef.current?.scrollBy({ top: delta, behavior: "smooth" });
  }, []);
  const scrollStageTo = useCallback((edge: "start" | "end"): void => {
    const stage = mainStageRef.current;
    if (stage === null) return;
    stage.scrollTo({ top: edge === "start" ? 0 : stage.scrollHeight, behavior: "smooth" });
  }, []);

  const pageReader = useCallback((direction: -1 | 1, distance: "half" | "full"): void => {
    if (view === "text" && textMode === "pdf") {
      const step = pdfSpread ? 2 : 1;
      setPdfPage((page) => Math.max(1, Math.min(pdfPages, page + direction * step)));
      return;
    }
    const stage = mainStageRef.current;
    if (stage === null) return;
    stage.scrollBy({ top: direction * stage.clientHeight * (distance === "half" ? 0.5 : 0.9), behavior: "smooth" });
  }, [pdfPages, pdfSpread, textMode, view]);

  const setReadingStatus = useCallback((status: ReadingStatus): void => {
    const workId = opened?.work?.id;
    if (workId === undefined) {
      setError("This file is not identified, so it has no reading status.");
      return;
    }
    api.setReadingState(workId, status).then((state) => {
      setOpened((current) => current === null || current.work === null || current.work.id !== workId ? current
        : { ...current, work: { ...current.work, reading_state: state } });
      setPapers((current) => current?.map((item) => item.work?.id === workId ? { ...item, readingStatus: state.status } : item) ?? null);
      setNotice(`Marked ${status}.`);
    }).catch((reason: unknown) => setError(failure(reason, "Could not set the reading status.")));
  }, [opened]);

  /** Create a highlight over `range`, or remove the reader's highlights it overlaps. */
  const toggleHighlight = useCallback((range: WordRange): void => {
    const copy = selectedIdRef.current;
    if (copy === null) return;
    const existing = overlappingHighlights(copyHighlights.filter((highlight) => highlight.origin === "user"), range);
    if (existing.length > 0) {
      Promise.all(existing.map((highlight) => api.deleteHighlight(highlight.id))).then(() => {
        const removed = new Set(existing.map((highlight) => highlight.id));
        setHighlights((current) => current.copy !== copy ? current : { copy, items: current.items.filter((highlight) => !removed.has(highlight.id)) });
        setNotice(existing.length === 1 ? "Highlight removed." : `${existing.length} highlights removed.`);
      }).catch((reason: unknown) => setError(failure(reason, "Could not remove the highlight")));
      return;
    }
    api.createHighlight(copy, { start_word: range.start_word, end_word: range.end_word }).then((highlight) => {
      setHighlights((current) => current.copy !== copy ? current : { copy, items: [...current.items, highlight] });
      setNotice(`Highlighted on page ${highlight.passage.page}.`);
    }).catch((reason: unknown) => setError(failure(reason, "Could not save the highlight")));
  }, [copyHighlights]);

  const executeCommand = useCallback((rawCommand: string): void => {
    const [name = "", ...extra] = rawCommand.trim().toLocaleLowerCase().split(/\s+/u);
    setCommandOpen(false);
    if (extra.length > 0) {
      setError(`Too many arguments for :${name}`);
      return;
    }
    const readerCommands = ["abstract", "overview", "glossary", "text", "pdf", "plain", "graph", "spread", "read", "reading", "unread"];
    if (selectedId === null && readerCommands.includes(name)) {
      setError("Open a paper before using this command.");
      return;
    }
    switch (name) {
      case "home": openHome(); break;
      case "history": openHome(true, "history"); break;
      case "library":
      case "switch": setSwitcherOpen(true); break;
      case "abstract": setView("abstract"); break;
      case "overview": setView("overview"); break;
      case "glossary": openGlossary(); break;
      case "text":
      case "pdf": setTextMode("pdf"); setView("text"); break;
      case "plain": setTextMode("plain"); setView("text"); break;
      case "graph":
        if (work === null) setError("This file is not identified, so it has no citation graph.");
        else setView("graph");
        break;
      case "spread": setTextMode("pdf"); setView("text"); setPdfSpread((spread) => !spread); break;
      case "ink": setDarkInk((value) => !value); break;
      case "help": setHelp(true); break;
      case "read":
      case "reading":
      case "unread": setReadingStatus(name); break;
      default: setError(`Unknown command :${name}`);
    }
  }, [openGlossary, openHome, selectedId, setReadingStatus, work]);

  useEffect(() => {
    const onFunctionKey = (event: KeyboardEvent): void => {
      if (event.defaultPrevented) return;
      if (event.key.length === 1 && document.querySelector('.pdf-reader[data-link-hints="true"]') !== null) return;
      if (event.target instanceof Element && event.target.closest(".notes-panel") !== null) return;
      if (event.key === "F1" || event.key === "F10") {
        event.preventDefault();
        setHelp(false);
        setCommandOpen(false);
        setSwitcherOpen((open) => !open);
      } else if (event.key === ":" && !isEditableTarget(event.target)) {
        event.preventDefault();
        setHelp(false);
        setSwitcherOpen(false);
        setCommandOpen(true);
      }
    };
    window.addEventListener("keydown", onFunctionKey, true);
    return () => window.removeEventListener("keydown", onFunctionKey, true);
  }, []);

  const overlayOpen = switcherOpen || commandOpen || help;

  useTabPhase({
    nativeTab: home,
    // The switcher and the command menu read Tab themselves; everywhere else
    // Tab steps through the reading phases of the current paper.
    overlayHandlesTab: home || switcherOpen || commandOpen,
    onCycle: cycleView,
  });

  const pageCount = copyIndex?.pages.length ?? opened?.copy.page_count ?? 1;
  const units = useMemo(() => unitsOf(fields, pageCount), [fields, pageCount]);
  const outline = useMemo(() => outlineOf(fields), [fields]);
  const unitOf = useCallback((entry: Section) => unitOfEntry(units, entry), [units]);
  const focusing = view === "overview" && focusUnit !== null && units[focusUnit] !== undefined;
  const openUnit = useCallback((unit: number): void => {
    setActiveUnit(unit);
    setFocusUnit(unit);
  }, []);
  const leaveUnitAt = useCallback((page: number): void => {
    setFocusUnit(null);
    openPage(page);
  }, [openPage]);

  // Model-field keys: O switches the Overview's segmentation, s opens the unit at the active
  // page, F asks for the fields a paper lacks.
  useEffect(() => {
    const onFieldKey = (event: KeyboardEvent): void => {
      if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey || isEditableTarget(event.target)) return;
      if (home || overlayOpen || notesOpen || markMode || focusing) return;
      if (event.target instanceof Element && event.target.closest(".notes-panel") !== null) return;
      if (event.key === "F" && (view === "abstract" || view === "overview" || view === "glossary")) {
        event.preventDefault(); event.stopImmediatePropagation();
        if (!fieldsPending(fields)) requestFields();
      } else if (event.key === "O" && view === "overview") {
        event.preventDefault(); event.stopImmediatePropagation();
        setOverviewMode((mode) => mode === "units" && outline.length > 0 ? "outline" : "units");
      } else if (event.key === "s" && view === "overview" && overviewMode === "units") {
        const unit = unitsOnPage(units, activePage)[0];
        if (unit === undefined) return;
        event.preventDefault(); event.stopImmediatePropagation();
        openUnit(units.indexOf(unit));
      }
    };
    window.addEventListener("keydown", onFieldKey, true);
    return () => window.removeEventListener("keydown", onFieldKey, true);
  });

  useGlobalKeys({
    enabled: !home && !overlayOpen && view !== "glossary" && view !== "graph" && !focusing
      && !(view === "overview" && overviewMode === "outline"),
    activePage,
    pageCount,
    view,
    textMode,
    onMovePage: setActivePage,
    onOpen: () => openPage(activePage),
    onGloss: () => { if (Date.now() >= suppressGlossUntil.current) openGlossary(); },
    onHelp: () => setHelp(true),
    onLiterature: () => {
      if (work === null) setNotice("This file is not identified, so it has no citation graph.");
      else setView("graph");
    },
    onSearch: () => {
      pendingSourceSearch.current = true;
      setTextMode("pdf");
      setView("text");
    },
    onOpenPicker: () => setSwitcherOpen((open) => !open),
    onToggleView: () => {
      if (view === "text" && textMode === "pdf") setView("overview");
      else { setTextMode("pdf"); setView("text"); }
    },
    onTogglePlain: () => {
      if (view === "text" && textMode === "plain") setTextMode("pdf");
      else { setTextMode("plain"); setView("text"); }
    },
    onToggleSpread: () => setPdfSpread((spread) => !spread),
    onEscape: () => {
      if (view !== "overview") setView("overview");
    },
    onPrevious: previous,
    onNext: next,
    onPreviousPaper: () => movePaper(-1),
    onNextPaper: () => movePaper(1),
    onInvert: () => setDarkInk((value) => !value),
    onToggleModelHighlights: () => setShowModelHighlights((value) => !value),
    onToggleUserHighlights: () => setShowUserHighlights((value) => !value),
    onToggleMarkMode: () => { if (copyIndex !== null) setMarkMode((value) => !value); },
    onZoom: (delta) => setPdfZoom((value) => Math.max(0.5, Math.min(2.5, value + delta))),
    onScroll: scrollStage,
    onScrollTo: scrollStageTo,
    onPage: pageReader,
  });

  useEffect(() => {
    if (notice === null) return;
    const timer = window.setTimeout(() => setNotice(null), 4_000);
    return () => window.clearTimeout(timer);
  }, [notice]);

  const readingPdf = !home && opened !== null && view === "text" && textMode === "pdf";

  useLayoutEffect(() => {
    if (!readingPdf) return;
    // Start each reading context at its fitted size.
    setPdfZoom(1);
  }, [readingPdf, selectedId]);
  const toolbarVisible = !readingPdf || toolbarPinned || toolbarPeek;
  useLayoutEffect(() => {
    const header = topbarRef.current;
    if (header === null) return;
    const measure = () => setTopbarHeight(toolbarVisible ? header.getBoundingClientRect().height : 0);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(header);
    return () => observer.disconnect();
  }, [toolbarVisible, home]);
  useEffect(() => {
    if (!readingPdf || toolbarPinned) return;
    const reveal = (event: MouseEvent) => {
      const target = event.target instanceof Element ? event.target : null;
      const overControls = target?.closest(".topbar, .pdf-toolbar, .reader-reveal") != null;
      if (event.clientY <= 8 || overControls) setToolbarPeek(true);
      else if (target?.closest(".notes-panel, .pdf-source-tools") != null) return;
      else if (!(topbarRef.current?.contains(document.activeElement) && document.activeElement?.matches(":focus-visible"))) setToolbarPeek(false);
    };
    window.addEventListener("mousemove", reveal);
    return () => window.removeEventListener("mousemove", reveal);
  }, [readingPdf, toolbarPinned]);
  useEffect(() => {
    if (!pendingSourceSearch.current || view !== "text" || textMode !== "pdf") return;
    pendingSourceSearch.current = false;
    const frame = requestAnimationFrame(() => window.dispatchEvent(new KeyboardEvent("keydown", { key: "/", bubbles: true })));
    return () => cancelAnimationFrame(frame);
  }, [view, textMode]);

  useEffect(() => {
    const onReaderKey = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.ctrlKey || event.metaKey || event.altKey) return;
      const target = event.target instanceof Element ? event.target : null;
      if (target?.closest(".notes-panel") != null) return;
      if (document.querySelector('.pdf-reader[data-link-hints="true"]') !== null) return;
      if (event.key === "/" && !isEditableTarget(event.target) && !home && !readingPdf && !overlayOpen && view !== "graph") {
        event.preventDefault(); event.stopImmediatePropagation(); pendingSourceSearch.current = true; setTextMode("pdf"); setView("text"); return;
      }
      if (!isEditableTarget(event.target) && event.key === "T" && readingPdf) {
        event.preventDefault(); event.stopImmediatePropagation();
        setToolbarPinned((value) => !value); setToolbarPeek(false); return;
      }
      if (!isEditableTarget(event.target) && event.key === "E" && !home) {
        // The PDF's WORD-end motion owns E in Visual/Cursor mode, regardless of the
        // registration order of the app and reader's capture listeners.
        if (document.querySelector('.pdf-reader[data-source-visual="true"], .pdf-reader[data-source-cursor="true"]') !== null) return;
        event.preventDefault(); event.stopImmediatePropagation();
        if (notesOpen) requestNotesClose(); else openNotes();
        return;
      }
      if (event.key !== "Escape" && event.key !== "q") return;
      if (event.key === "q" && isEditableTarget(event.target)) return;
      // The graph's tag picker closes itself.
      if (document.querySelector('.citation-graph[data-local-mode="true"]') !== null) return;
      // Close one layer only. Local source selection gets first refusal.
      let close: (() => void) | null = null;
      if (commandOpen) close = () => setCommandOpen(false);
      else if (switcherOpen) close = () => setSwitcherOpen(false);
      else if (help) close = () => setHelp(false);
      else {
        if (quitLocalMode()) { event.preventDefault(); event.stopImmediatePropagation(); return; }
        if (focusing) close = () => setFocusUnit(null);
        else if (markMode) close = () => setMarkMode(false);
        else if (notesOpen) close = () => { requestNotesClose(); };
        else if (!home && view !== "overview") close = () => setView("overview");
        else if (!home) close = () => openHome();
        else if (route === "history" && event.key === "q") close = () => openHome();
      }
      if (close !== null) { event.preventDefault(); event.stopImmediatePropagation(); flushSync(close); }
    };
    window.addEventListener("keydown", onReaderKey, true);
    return () => window.removeEventListener("keydown", onReaderKey, true);
  }, [commandOpen, focusing, help, home, markMode, notesOpen, openHome, openNotes, overlayOpen, readingPdf, requestNotesClose, route, switcherOpen, view]);

  const byline = useMemo(() => {
    if (paper === undefined) return "";
    const first = paper.authors[0];
    const authors = first === undefined ? "" : paper.authorCount > 2 ? `${first} et al.` : paper.authors.join(" & ");
    return [authors, paper.year === null ? "" : String(paper.year), title].filter((part) => part !== "").join(" — ");
  }, [paper, title]);

  const viewButton = (value: ViewMode, label: string, disabled = false) => <button
    type="button"
    className={view === value ? "is-active" : ""}
    aria-current={view === value ? "page" : undefined}
    disabled={disabled}
    title={disabled ? "This file is not identified, so it has no citation graph" : undefined}
    onClick={() => {
      setHelp(false);
      if (value === "text") setTextMode("pdf");
      setView(value);
    }}
  >{label}</button>;

  return (
    <div className={`app-shell ${home ? "is-home" : ""} ${notesOpen ? "has-notes" : ""} ${readingPdf ? "is-reading" : ""}`} style={{ "--topbar-height": `${topbarHeight}px` } as CSSProperties}>
      {readingPdf && <button className="reader-reveal" type="button" aria-label="Show reader controls (T)" onFocus={() => setToolbarPeek(true)} onClick={() => { setToolbarPinned((value) => !value); setToolbarPeek(false); }} />}
      <div className="workspace">
        <header className="topbar" ref={topbarRef} hidden={!toolbarVisible}
          onFocusCapture={() => setToolbarPeek(true)} onBlurCapture={(event) => {
            const nextFocus = event.relatedTarget;
            if (!event.currentTarget.contains(nextFocus) && !(nextFocus instanceof Element && nextFocus.closest(".notes-panel, .pdf-source-tools") !== null)) setToolbarPeek(false);
          }}>
          <nav className="workspace-navigation" aria-label="Library navigation">
            <button type="button" aria-label="Lysilogy home" title="Home" onClick={() => openHome()}>⌂</button>
            <button type="button" aria-label="Find a paper (F1)" title="Find a paper (F1 / F10)" onClick={() => setSwitcherOpen(true)}>⌕</button>
            <button type="button" aria-label="Reading history (g r)" title="Reading history (g r)" onClick={() => openHome(true, "history")}>↺</button>
          </nav>
          {home ? <span className="home-topbar-label">{route === "history" ? "Reading history" : "Library"}</span> : <div className="view-switch" role="group" aria-label="Reader view">
            {viewButton("abstract", "Abstract")}
            {viewButton("overview", "Overview")}
            {viewButton("glossary", "Glossary")}
            {viewButton("text", "Text")}
            {viewButton("graph", "Graph", opened !== null && work === null)}
          </div>}
          <div className="topbar-actions">
            {!home && <button className="queue-button notes-toggle" type="button" aria-pressed={notesOpen} title="Markdown notes (E)" onClick={() => { if (notesOpen) requestNotesClose(); else openNotes(); }}>Notes <kbd>E</kbd></button>}
            {readingPdf && <button className="queue-button toolbar-pin" type="button" aria-pressed={toolbarPinned} title="Pin reader controls (T)" onClick={() => { setToolbarPinned((value) => !value); setToolbarPeek(false); }}>Pin <kbd>T</kbd></button>}
            {!home && (opened === null ? <span className="current-paper-label">Opening paper…</span>
              : <span className="current-paper-label" title={byline}>{byline}</span>)}
          </div>
        </header>

        <main className="main-stage" ref={mainStageRef} tabIndex={-1}>
          {loading && home && route === "home" && (
            <div className="center-state"><span className="loader large" /><p>Opening the library…</p></div>
          )}
          {home && route === "history" && <HistoryPage
            keyboardEnabled={!overlayOpen} papers={papers ?? []}
            onOpenCopy={(copy, page) => selectPaper(copy, true, page)} onNotice={setNotice} onError={setError} />}
          {!loading && home && route === "home" && <HomePage papers={papers ?? []}
            darkInk={darkInk} onToggleInk={() => setDarkInk((value) => !value)}
            query={homeQuery} onQuery={setHomeQuery} onSelect={(id) => selectPaper(id)} activeId={homeActiveId} onActive={setHomeActiveId}
            keyboardEnabled={!overlayOpen} />}
          {!home && opened === null && <div className="center-state"><span className="loader large" /><p>Opening paper…</p></div>}
          {selectedId !== null && opened !== null && (view === "abstract" ? (
            <AbstractView
              key={selectedId}
              copy={opened.copy}
              work={opened.work}
              papers={papers ?? []}
              onOpenCopy={(copy) => selectPaper(copy)}
              onReadingStatus={setReadingStatus}
              onContinue={() => setView("overview")}
              fields={fields}
              onOpenPage={openPage}
              onRequestFields={requestFields}
            />
          ) : focusing ? (
            <SectionFocus
              copy={selectedId}
              url={api.copyFile(selectedId)}
              title={title}
              model={fields?.sections?.model ?? ""}
              units={units}
              index={focusUnit}
              highlights={copyHighlights}
              darkInk={darkInk}
              keyboardEnabled={!overlayOpen && !notesOpen}
              toolbarVisible
              onToggleHighlight={toggleHighlight}
              onToggleInk={() => setDarkInk((value) => !value)}
              onUnit={openUnit}
              onFullPaper={leaveUnitAt}
            />
          ) : view === "overview" && overviewMode === "outline" ? (
            <section className="atlas-shell" aria-label="Paper overview">
              <SegmentationToggle mode={overviewMode} onMode={setOverviewMode} outlineCount={outline.length} unitCount={units.length} />
              <OutlineView outline={outline} units={units} unitOf={unitOf} active={activeOutline} onActive={setActiveOutline}
                onOpenUnit={openUnit} onOpenPage={openPage} keyboardEnabled={!overlayOpen && !notesOpen} />
            </section>
          ) : view === "overview" ? (
            <PageGrid
              key={selectedId}
              url={api.copyFile(selectedId)}
              title={title}
              index={copyIndex}
              indexError={indexError}
              highlights={copyHighlights}
              activePage={activePage}
              darkInk={darkInk}
              showModel={showModelHighlights}
              showUser={showUserHighlights}
              markMode={markMode}
              onActivePage={setActivePage}
              onOpenPage={openPage}
              onShowModel={() => setShowModelHighlights((value) => !value)}
              onShowUser={() => setShowUserHighlights((value) => !value)}
              onMarkMode={() => setMarkMode((value) => !value)}
              onToggleHighlight={toggleHighlight}
              units={units}
              onOpenUnit={openUnit}
              header={units.length > 0
                ? <SegmentationToggle mode={overviewMode} onMode={setOverviewMode} outlineCount={outline.length} unitCount={units.length} />
                : <FieldsAbsent fields={fields} task="structure" heading="No logical units yet" onRequest={requestFields}>
                  <p>A model groups the pages into the steps of the paper's argument. Until it has, the Overview shows the pages and your highlights.</p>
                </FieldsAbsent>}
              footer={units.length > 0 && <>
                <p className="unit-index-hint"><kbd>s</kbd> read the unit at the selected page · <kbd>O</kbd> printed outline</p>
                <UnitIndex units={units} active={activeUnit} onOpen={openUnit} />
              </>}
            />
          ) : view === "glossary" ? (
            <GlossaryView title={title} fields={fields} onOpenPage={openPage} onRequest={requestFields} />
          ) : view === "graph" && work !== null ? (
            <CitationGraph
              key={work.id}
              work={work.id}
              papers={papers ?? []}
              keyboardEnabled={!overlayOpen && !notesOpen}
              onOpenCopy={(copy) => selectPaper(copy)}
            />
          ) : (
            <section className="text-view" aria-label="Full paper text">
              {textMode === "plain" ? (
                <PlainText title={title} index={copyIndex} error={indexError} onOpenPage={openPage} />
              ) : opened.copy.format !== "pdf" ? (
                <div className="center-state"><p>This file is {opened.copy.format.toUpperCase()}; only PDFs can be read here.</p></div>
              ) : (
                <PdfReader
                  key={selectedId}
                  copy={selectedId}
                  toolbarVisible={toolbarVisible}
                  url={api.copyFile(selectedId)}
                  title={title}
                  highlights={copyHighlights}
                  onToggleHighlight={toggleHighlight}
                  page={pdfPage}
                  zoom={pdfZoom}
                  darkInk={darkInk}
                  spread={pdfSpread}
                  keyboardEnabled={!overlayOpen}
                  onZoom={(delta) => setPdfZoom((value) => Math.max(.5, Math.min(2.5, value + delta)))}
                  onPage={setPdfPage}
                  onPageCount={setPdfPages}
                  onGloss={() => { if (Date.now() >= suppressGlossUntil.current) openGlossary(); }}
                  onToggleInk={() => setDarkInk((value) => !value)}
                  onToggleSpread={() => setPdfSpread((spread) => !spread)}
                />
              )}
            </section>
          ))}
        </main>
      </div>

      {notesOpen && selectedId !== null && <NotesPanel key={selectedId} copyId={selectedId} onClose={closeNotes} onFocusReader={focusReaderPane} />}
      {help && <HelpOverlay onClose={() => setHelp(false)} />}
      {switcherOpen && (
        <PaperSwitcher
          papers={papers ?? []}
          selectedId={selectedId}
          onClose={() => setSwitcherOpen(false)}
          onSelect={selectFromSwitcher}
        />
      )}
      {commandOpen && <CommandMenu onClose={() => setCommandOpen(false)} onExecute={executeCommand} />}

      {error !== null && (
        <div className="toast error-toast" role="alert">
          <span>{error}</span>
          <button type="button" onClick={() => setError(null)}>×</button>
        </div>
      )}
      {notice !== null && <div className="toast" role="status">{notice}</div>}
    </div>
  );
}
