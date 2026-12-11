import { flushSync } from "react-dom";
import { NotesPanel } from "./components/NotesPanel";
import { SectionFocus } from "./components/SectionFocus";
import { capturePages, animatePages, type PageSnapshot } from "./lib/pageTransition";
import { sectionPages } from "./lib/sectionScope";
import { handleNotesPaneKey } from "./lib/notesPaneKeys";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from "react";

import { AbstractView } from "./components/AbstractView";
import { PaperHeading } from "./components/PaperHeading";
import { CommandMenu } from "./components/CommandMenu";
import { PassageQuestion } from "./components/PassageQuestion";
import { DigestPanel } from "./components/DigestPanel";
import { ExperimentPanel } from "./components/ExperimentPanel";
import { ReviewPanel } from "./components/ReviewPanel";
import { GlossaryView } from "./components/GlossPanel";
import { HelpOverlay } from "./components/HelpOverlay";
import { HomePage } from "./components/HomePage";
import { ImportPdfDialog } from "./components/ImportPdfDialog";
import { MarkdownReader } from "./components/MarkdownReader";
import { PaperSwitcher } from "./components/PaperSwitcher";
import { HistoryPage } from "./components/HistoryPage";
import { ListMembership } from "./components/ListMembership";
import { ListPage } from "./components/ListPage";
import { ListPicker } from "./components/ListPicker";
import { GenerationStrip, ListsPage } from "./components/ListsPage";
import { PdfReader } from "./components/PdfReader";
import { requestObjectGrading } from "./components/PdfObjectGrading";
import { LiteratureGraph } from "./components/LiteratureGraph";
import { LITERATURE_QUIT_EVENT } from "./lib/literatureEvents";
import type { SourceFocus } from "./components/PdfSourceTools";
import { QueuePanel } from "./components/QueuePanel";
import { ReaderToolsPanel } from "./components/ReaderToolsPanel";
import { SectionAtlas } from "./components/SectionAtlas";
import { useGlobalKeys } from "./hooks/useGlobalKeys";
import { useHistoryCapture } from "./hooks/useHistoryCapture";
import { restoreTarget } from "./lib/historyCapture";
import { useTabPhase } from "./hooks/useTabPhase";
import { api } from "./lib/api";
import { gradesApi } from "./lib/objects";
import {
  LISTS_CHANGED_EVENT,
  OPEN_LIST_MEMBERSHIP_EVENT,
  OPEN_LIST_PICKER_EVENT,
  sendListCommand,
  type PickerTarget,
} from "./lib/listEvents";
import { parseAppCommand, parseAppRoute, resolveListTitle, routeHash, sameRoute, type AppCommand, type AppRoute } from "./lib/listRoute";
import type { ListViewId } from "./lib/listViews";
import { useGeneration, type GenerationRun } from "./lib/useGeneration";
import type {
  ListMembership as PaperListMembership,
  AnalysisProvider,
  Clarification,
  Highlight,
  LayoutSentence,
  LibraryResponse,
  PaperMap,
  PaperSection,
  PaperView,
  ProcessingQueue,
  ReadingPosition,
} from "./types";

type Panel = "digest" | "help" | null;
type ViewMode = "abstract" | "overview" | "glossary" | "text" | "sources";
type TextMode = "markdown" | "pdf";

const VIEW_ORDER: ViewMode[] = ["abstract", "overview", "glossary", "text", "sources"];
const VIEW_STORAGE_KEY = "lysilogy.reader-view";
const OVERVIEW_MODE_STORAGE_KEY = "lysilogy.overview-mode";

type OverviewMode = "units" | "outline";

function initialOverviewMode(): OverviewMode {
  try {
    return window.localStorage.getItem(OVERVIEW_MODE_STORAGE_KEY) === "outline" ? "outline" : "units";
  } catch {
    return "units";
  }
}

const PROCESSING_STATES = new Set(["queued", "extracting", "analyzing"]);

function isEditableTarget(target: EventTarget | null): boolean {
  return (
    target instanceof HTMLInputElement ||
    target instanceof HTMLTextAreaElement ||
    target instanceof HTMLSelectElement ||
    (target instanceof HTMLElement && target.isContentEditable)
  );
}

function focusReaderPane(): void {
  const reader = document.querySelector<HTMLElement>(".section-focus .pdf-reader")
    ?? document.querySelector<HTMLElement>(".main-stage .pdf-reader")
    ?? document.querySelector<HTMLElement>(".section-boxes button.is-active")
    ?? document.querySelector<HTMLElement>(".main-stage");
  reader?.focus({ preventScroll: true });
}

function initialPaperId(): string | null {
  const params = new URLSearchParams(window.location.hash.replace(/^#/u, ""));
  return params.get("paper");
}

function initialView(): ViewMode {
  try {
    const stored = window.localStorage.getItem(VIEW_STORAGE_KEY);
    return VIEW_ORDER.includes(stored as ViewMode) ? stored as ViewMode : "abstract";
  } catch {
    return "abstract";
  }
}

export function App() {
  const [library, setLibrary] = useState<LibraryResponse | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(initialPaperId);
  const selectedIdRef = useRef(selectedId);
  const paperRequest = useRef(0);
  const appliedPaperRequest = useRef(0);
  useEffect(() => { selectedIdRef.current = selectedId; }, [selectedId]);
  const [paperView, setPaperView] = useState<PaperView | null>(null);
  const [pageSnapshots, setPageSnapshots] = useState<PageSnapshot[]>([]);
  const focusRestore = useRef<{ scroll: number } | null>(null);
  const [activeSection, setActiveSection] = useState(0);
  const [preferredOverviewMode, setOverviewMode] = useState<OverviewMode>(initialOverviewMode);
  const [activeOutline, setActiveOutline] = useState(0);
  const [refreshingComponent, setRefreshingComponent] = useState<"abstract" | "context" | "structure" | null>(null);
  const [panel, setPanel] = useState<Panel>(null);
  const [preferredView, setView] = useState<ViewMode>(initialView);
  const view: ViewMode = paperView?.analysis == null && preferredView !== "sources" ? "text" : preferredView;
  const [textMode, setTextMode] = useState<TextMode>("pdf");
  const [switcherOpen, setSwitcherOpen] = useState(false);
  const [importOpen, setImportOpen] = useState(false);
  const [commandOpen, setCommandOpen] = useState(false);
  const [queueOpen, setQueueOpen] = useState(false);
  const [experimentOpen, setExperimentOpen] = useState(false);
  const [reviewOpen, setReviewOpen] = useState(false);
  const [sourceFocus, setSourceFocus] = useState<(SourceFocus & { paperId: string }) | null>(null);
  const sourceFocusNonce = useRef(0);
  const [toolsTab, setToolsTab] = useState<"supercut" | "references" | null>(null);
  const [referenceSeed, setReferenceSeed] = useState<{ text: string; page: number } | null>(null);
  const [focusQueueFeedback, setFocusQueueFeedback] = useState(false);
  const [queue, setQueue] = useState<ProcessingQueue>({ jobs: [] });
  const [homeQuery, setHomeQuery] = useState("");
  const [homeActiveId, setHomeActiveId] = useState<string | null>(null);
  const [provider, setProvider] = useState<AnalysisProvider>("openrouter");
  const [pdfPage, setPdfPage] = useState(1);
  const [pdfPages, setPdfPages] = useState(1);
  const [pdfZoom, setPdfZoom] = useState(1);
  const [pdfSpread, setPdfSpread] = useState(false);
  const [darkInk, setDarkInk] = useState(true);
  const [paperMap, setPaperMap] = useState<PaperMap | null>(null);
  const [mapLoading, setMapLoading] = useState(false);
  const [showAiHighlights, setShowAiHighlights] = useState(true);
  const [showUserHighlights, setShowUserHighlights] = useState(true);
  const [markMode, setMarkMode] = useState(false);
  const [clarifySeed, setClarifySeed] = useState("");
  const [sourceQuestion, setSourceQuestion] = useState<{ text: string; page: number } | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [appRoute, setAppRoute] = useState<AppRoute | null>(() => parseAppRoute(window.location.hash));
  const appRouteRef = useRef(appRoute);
  const [pickerTarget, setPickerTarget] = useState<PickerTarget | null>(null);
  const [membershipTarget, setMembershipTarget] = useState<PickerTarget | null>(null);
  const [listsVersion, setListsVersion] = useState(0);
  const [membershipsVersion, setMembershipsVersion] = useState(0);
  const [memberships, setMemberships] = useState<PaperListMembership[]>([]);
  // `g l` and `g r` swallow the second key, so the pending `g` must not open the glossary.
  const suppressGlossUntil = useRef(0);
  const listOverlay = pickerTarget !== null || membershipTarget !== null;
  useEffect(() => { appRouteRef.current = appRoute; }, [appRoute]);
  useHistoryCapture({
    paperId: selectedId,
    view: view === "text" ? textMode : view,
    listId: appRoute?.kind === "list" ? appRoute.listId : null,
  });
  const mainStageRef = useRef<HTMLElement>(null);
  const closeReaderTools = useCallback(() => setToolsTab(null), []);
  const home = selectedId === null;
  const [notesOpen, setNotesOpen] = useState(false);
  const openNotes = useCallback(() => {
    setNotesOpen(true);
  }, []);
  const closeNotes = useCallback(() => {
    setNotesOpen(false);
    requestAnimationFrame(focusReaderPane);
  }, []);
  const [toolbarPinned, setToolbarPinned] = useState(false);
  const [toolbarPeek, setToolbarPeek] = useState(false);
  const [topbarHeight, setTopbarHeight] = useState(0);
  const topbarRef = useRef<HTMLElement>(null);
  const pendingSourceSearch = useRef(false);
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

  useEffect(() => {
    try {
      window.localStorage.setItem(OVERVIEW_MODE_STORAGE_KEY, preferredOverviewMode);
    } catch {
      // A per-viewer convenience only.
    }
  }, [preferredOverviewMode]);

  const refreshLibrary = useCallback(async (): Promise<LibraryResponse> => {
    const next = await api.library();
    setLibrary(next);
    return next;
  }, []);

  const refreshQueue = useCallback(async (): Promise<ProcessingQueue> => {
    const next = await api.queue();
    setQueue(next);
    return next;
  }, []);

  const loadPaper = useCallback(async (id: string): Promise<PaperView> => {
    const request = ++paperRequest.current;
    const next = await api.paper(id);
    // A slower request may finish after navigation to another paper or home.
    if (selectedIdRef.current === id && request > appliedPaperRequest.current) {
      appliedPaperRequest.current = request;
      setPaperView(next);
    }
    setLibrary((current) => current === null ? null : { ...current,
      papers: current.papers.map((paper) => paper.id === id ? next.paper : paper) });
    return next;
  }, []);

  useEffect(() => {
    let cancelled = false;
    void api.queue().then((nextQueue) => {
      if (!cancelled) setQueue(nextQueue);
    }).catch(() => {
      // The library remains usable if an older backend does not expose queue state.
    });
    void api
      .library()
      .then((nextLibrary) => {
        if (cancelled) return;
        setLibrary(nextLibrary);
        setLoading(false);
        const requested = selectedIdRef.current;
        if (requested === null) return;
        if (!nextLibrary.papers.some((paper) => paper.id === requested)) {
          selectedIdRef.current = null;
          setSelectedId(null);
          window.history.replaceState(null, "", "#home");
          setError("This paper is no longer in the library.");
          return;
        }
        void loadPaper(requested).catch((reason: unknown) => {
          if (!cancelled && selectedIdRef.current === requested) setError(reason instanceof Error ? reason.message : "Could not load paper");
        });
      })
      .catch((reason: unknown) => {
        if (!cancelled) setError(reason instanceof Error ? reason.message : "Could not load library");
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
    // The initial URL selection is intentionally read only once.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const onFunctionKey = (event: KeyboardEvent): void => {
      if (event.defaultPrevented || document.querySelector(".import-pdf-dialog") !== null) return;
      if (document.querySelector("[data-list-overlay]") !== null) return;
      if (event.key.length === 1 && document.querySelector('.pdf-reader[data-link-hints="true"], .pdf-reader[data-object-grading="true"]') !== null) return;
      if (event.target instanceof Element && event.target.closest(".notes-panel") !== null) return;
      if (event.key === "F1") {
        event.preventDefault();
        focusRestore.current = null;
        setPanel(null);
        setSwitcherOpen((open) => !open);
        setCommandOpen(false);
        setQueueOpen(false);
      } else if (event.key === "F10") {
        event.preventDefault();
        setPanel(null);
        setCommandOpen(false);
        setQueueOpen(false);
        setSwitcherOpen((open) => !open);
      } else if (event.key === "F2") {
        event.preventDefault();
        setCommandOpen(false);
        setReviewOpen((open) => !open);
      } else if (event.key === ":" && !isEditableTarget(event.target)) {
        event.preventDefault();
        setPanel(null);
        setSwitcherOpen(false);
        setQueueOpen(false);
        setCommandOpen(true);
      } else if (event.key === "Q" && !isEditableTarget(event.target)) {
        event.preventDefault();
        setSwitcherOpen(false);
        setCommandOpen(false);
        setFocusQueueFeedback(false);
        setQueueOpen((open) => !open);
        void refreshQueue();
      }
    };
    window.addEventListener("keydown", onFunctionKey, true);
    return () => window.removeEventListener("keydown", onFunctionKey, true);
  }, [refreshQueue]);

  useEffect(() => {
    if (!notesOpen) return;
    const onPaneKey = (event: KeyboardEvent): void => { handleNotesPaneKey(event); };
    window.addEventListener("keydown", onPaneKey, true);
    return () => window.removeEventListener("keydown", onPaneKey, true);
  }, [notesOpen]);

  const processing =
    (paperView !== null && PROCESSING_STATES.has(paperView.paper.status.state)) ||
    queue.jobs.some(
      (job) =>
        job.paper_id === selectedId &&
        (job.status.state === "queued" || job.status.state === "running"),
    );
  const analysisNeedsRefresh = paperView?.analysis != null && paperView.analysis.schema_version < 4;
  const queueHasActive = queue.jobs.some(
    (job) => job.status.state === "queued" || job.status.state === "running",
  );

  useEffect(() => {
    if (!queueOpen && !queueHasActive && !processing) return;
    const timer = window.setInterval(() => {
      const requests: Array<Promise<unknown>> = [refreshQueue()];
      if (queueHasActive) requests.push(refreshLibrary());
      if (processing && selectedId !== null) {
        requests.push(loadPaper(selectedId));
      }
      void Promise.all(requests).catch((reason: unknown) => {
        setError(reason instanceof Error ? reason.message : "Could not refresh analysis status");
      });
    }, 850);
    return () => window.clearInterval(timer);
  }, [loadPaper, processing, queueHasActive, queueOpen, refreshLibrary, refreshQueue, selectedId]);

  const selectPaper = useCallback(
    function navigateToPaper(id: string, updateHistory = true): void {
      if (id !== selectedIdRef.current && requestNotesClose(() => navigateToPaper(id, updateHistory))) return;
      if (id === selectedIdRef.current) {
        return;
      }
      if (updateHistory) window.history.pushState(null, "", `#paper=${encodeURIComponent(id)}`);
      selectedIdRef.current = id;
      appliedPaperRequest.current = ++paperRequest.current;
      focusRestore.current = null;
      setActiveSection(0);
      setActiveOutline(0);
      setPanel(null);
      setSwitcherOpen(false);
      setCommandOpen(false);
      setQueueOpen(false);
      setExperimentOpen(false);
      setSourceFocus(null);
      setToolsTab(null);
      setClarifySeed("");
      setSourceQuestion(null);
      setPaperMap(null);
      setMapLoading(false);
      setMarkMode(false);
      setPdfPage(1);
      setView("abstract");
      setTextMode("pdf");
      setSelectedId(id);
      setAppRoute(null);
      setPaperView(null);
      setError(null);
      void loadPaper(id).catch((reason: unknown) => {
        if (selectedIdRef.current === id) setError(reason instanceof Error ? reason.message : "Could not load paper");
      });
    },
    [loadPaper, requestNotesClose],
  );

  const openHome = useCallback(function navigateHome(updateHistory = true): void {
    if (requestNotesClose(() => navigateHome(updateHistory))) return;
    if (updateHistory && window.location.hash !== "#home") window.history.pushState(null, "", "#home");
    if (selectedIdRef.current !== null) setHomeActiveId(selectedIdRef.current);
    selectedIdRef.current = null;
    appliedPaperRequest.current = ++paperRequest.current;
    focusRestore.current = null;
    setSelectedId(null);
    setAppRoute(null);
    setPaperView(null);
    setPaperMap(null);
    setMapLoading(false);
    setActiveSection(0);
    setPanel(null);
    setClarifySeed("");
    setSourceQuestion(null);
    setSwitcherOpen(false);
    setCommandOpen(false);
    setQueueOpen(false);
    setExperimentOpen(false);
    setToolsTab(null);
    setError(null);
  }, [requestNotesClose]);

  const openRoute = useCallback(function navigateToRoute(route: AppRoute, history: "push" | "replace" = "push"): void {
    if (selectedIdRef.current !== null && requestNotesClose(() => navigateToRoute(route, history))) return;
    const hash = routeHash(route);
    if (window.location.hash !== hash) {
      if (history === "push") window.history.pushState(null, "", hash);
      else window.history.replaceState(null, "", hash);
    }
    if (selectedIdRef.current !== null) openHome(false);
    setPanel(null);
    setSwitcherOpen(false);
    setCommandOpen(false);
    setQueueOpen(false);
    setPickerTarget(null);
    setMembershipTarget(null);
    setAppRoute((current) => sameRoute(current, route) ? current : route);
  }, [openHome, requestNotesClose]);

  const openList = useCallback((listId: string, view: ListViewId = 1): void => {
    openRoute({ kind: "list", listId, view });
  }, [openRoute]);

  // What the list keys need to know without re-registering their listener on every render.
  const listKeyContext = useRef({ blocked: false, selectedId: null as string | null, papers: [] as LibraryResponse["papers"], openRoute });
  useEffect(() => {
    listKeyContext.current = {
      blocked: commandOpen || switcherOpen || queueOpen || experimentOpen || toolsTab !== null || panel !== null
        || sourceQuestion !== null || notesOpen || listOverlay || importOpen,
      selectedId,
      papers: library?.papers ?? [],
      openRoute,
    };
  });

  // `g l` and `g r` open the lists and the history; `Y` adds to a list and `M` shows the lists an item is on.
  // Registered once, before any reader surface mounts, so those surfaces' own `g` handling sees the keys second.
  useEffect(() => {
    let pendingG = 0;
    const resolveTarget = (): PickerTarget | null => {
      const context = listKeyContext.current;
      const active = document.activeElement instanceof Element ? document.activeElement : null;
      const declared = active?.closest<HTMLElement>("[data-list-target-work], [data-list-target-paper]")
        ?? document.querySelector<HTMLElement>(".list-page[data-list-target-work], .list-page[data-list-target-paper]");
      if (declared !== null) {
        const { listTargetWork: workId, listTargetPaper: paperId, listTargetTitle: title } = declared.dataset;
        return { ...(workId === undefined ? {} : { workId }), ...(paperId === undefined ? {} : { paperId }), ...(title === undefined ? {} : { title }) };
      }
      const graphNode = active?.closest<HTMLElement>(".literature-graph [data-node-id]") ?? null;
      if (graphNode?.dataset.nodeId !== undefined) return { workId: graphNode.dataset.nodeId };
      // The graph's j/k moves .is-active without moving focus.
      const activeNode = document.querySelector<HTMLElement>(".literature-graph .literature-node.is-active[data-node-id]");
      if (activeNode?.dataset.nodeId !== undefined) {
        const label = activeNode.getAttribute("aria-label");
        return { workId: activeNode.dataset.nodeId, ...(label === null || label === "" ? {} : { title: label }) };
      }
      if (context.selectedId !== null) {
        const paper = context.papers.find((entry) => entry.id === context.selectedId);
        return { paperId: context.selectedId, ...(paper === undefined ? {} : { title: paper.metadata.title }) };
      }
      const card = document.querySelector<HTMLElement>(".paper-card.is-active");
      const cardPaperId = card?.dataset.paperId;
      if (cardPaperId === undefined) return null;
      const cardPaper = context.papers.find((entry) => entry.id === cardPaperId);
      return { paperId: cardPaperId, ...(cardPaper === undefined ? {} : { title: cardPaper.metadata.title }) };
    };
    const onKey = (event: KeyboardEvent): void => {
      if (event.defaultPrevented || event.isComposing || event.ctrlKey || event.metaKey || event.altKey) return;
      const target = event.target instanceof Element ? event.target : null;
      if (isEditableTarget(event.target) || target?.closest(".notes-panel") != null
        || document.querySelector("[data-list-overlay]") !== null
        || document.querySelector('.pdf-reader[data-source-cursor="true"], .pdf-reader[data-source-visual="true"], .pdf-reader[data-source-local-mode="true"], .pdf-reader[data-link-hints="true"]') !== null
        || listKeyContext.current.blocked) {
        pendingG = 0;
        return;
      }
      const now = Date.now();
      const key = event.key;
      const afterG = pendingG !== 0 && now - pendingG < 600;
      pendingG = 0;
      if (afterG && (key === "l" || key === "r")) {
        event.preventDefault();
        event.stopImmediatePropagation();
        suppressGlossUntil.current = now + 900;
        listKeyContext.current.openRoute({ kind: key === "l" ? "lists" : "history" });
        return;
      }
      if (key === "g") {
        // Not consumed: gg and the glossary prefix keep working. A bare g followed by l or r is ours.
        pendingG = afterG ? 0 : now;
        return;
      }
      if (key !== "Y" && key !== "M") return;
      const picked = resolveTarget();
      if (picked === null) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      if (key === "Y") setPickerTarget(picked);
      else setMembershipTarget(picked);
    };
    const onOpenPicker = (event: Event): void => {
      if (event instanceof CustomEvent) setPickerTarget(event.detail as PickerTarget);
    };
    const onOpenMembership = (event: Event): void => {
      if (event instanceof CustomEvent) setMembershipTarget(event.detail as PickerTarget);
    };
    window.addEventListener("keydown", onKey, true);
    window.addEventListener(OPEN_LIST_PICKER_EVENT, onOpenPicker);
    window.addEventListener(OPEN_LIST_MEMBERSHIP_EVENT, onOpenMembership);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener(OPEN_LIST_PICKER_EVENT, onOpenPicker);
      window.removeEventListener(OPEN_LIST_MEMBERSHIP_EVENT, onOpenMembership);
    };
  }, []);

  // The lists a paper is on, for the chips under its title.
  useEffect(() => {
    const bump = (): void => setMembershipsVersion((version) => version + 1);
    window.addEventListener(LISTS_CHANGED_EVENT, bump);
    return () => window.removeEventListener(LISTS_CHANGED_EVENT, bump);
  }, []);
  useEffect(() => {
    if (selectedId === null) {
      window.queueMicrotask(() => setMemberships([]));
      return;
    }
    const controller = new AbortController();
    void api.paperLists(selectedId, controller.signal).then((found) => {
      if (!controller.signal.aborted) setMemberships(found.memberships);
    }).catch(() => {
      if (!controller.signal.aborted) setMemberships([]);
    });
    return () => controller.abort();
  }, [membershipsVersion, selectedId]);

  useEffect(() => {
    const readRoute = (): void => {
      const id = initialPaperId();
      const route = parseAppRoute(window.location.hash);
      // Browsers emit both events for a single back/forward hash traversal.
      if (id === selectedIdRef.current) {
        setAppRoute((current) => sameRoute(current, route) ? current : route);
        return;
      }
      const applyRoute = () => {
        if (id === null) {
          openHome(false);
          setAppRoute(route);
        }
        else if (library !== null && !library.papers.some((paper) => paper.id === id)) {
          openHome(false);
          window.history.replaceState(null, "", "#home");
          setError("This paper is no longer in the library.");
        } else selectPaper(id, false);
      };
      const requestedHash = window.location.hash;
      if (requestNotesClose(() => { window.history.replaceState(null, "", requestedHash); applyRoute(); })) {
        // Keep the visible paper and URL together while an unsaved note awaits a decision.
        window.history.replaceState(null, "", selectedIdRef.current === null ? "#home" : `#paper=${encodeURIComponent(selectedIdRef.current)}`);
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
  }, [library, openHome, requestNotesClose, selectPaper]);

  const selectFromSwitcher = useCallback(
    (id: string): void => {
      setSwitcherOpen(false);
      selectPaper(id);
    },
    [selectPaper],
  );

  const analyze = useCallback((chosenProvider: AnalysisProvider = provider): void => {
    if (selectedId === null || processing) return;
    setError(null);
    setNotice(
      `${analysisNeedsRefresh ? "Refresh queued" : "Queued"} for ${chosenProvider}. Press Q to watch the live tasklist.`,
    );
    void api
      .analyze(
        selectedId,
        chosenProvider,
        paperView?.paper.status.state === "failed" || paperView?.paper.status.state === "ready",
      )
      .then(() => Promise.all([loadPaper(selectedId), refreshLibrary(), refreshQueue()]))
      .catch((reason: unknown) => {
        setError(reason instanceof Error ? reason.message : "Could not start analysis");
      });
  }, [
    analysisNeedsRefresh,
    loadPaper,
    paperView?.paper.status.state,
    processing,
    provider,
    refreshLibrary,
    refreshQueue,
    selectedId,
  ]);

  const sections = useMemo(() => paperView?.analysis?.sections ?? [], [paperView?.analysis]);
  const selectedSection = sections[activeSection] ?? null;
  const outline = useMemo(() => paperView?.analysis?.outline ?? [], [paperView?.analysis]);
  // A paper without printed headings always shows its logical units.
  const overviewMode: OverviewMode = outline.length > 0 ? preferredOverviewMode : "units";
  const outlineUnit = useCallback((index: number): number | null => {
    const unit = sections.findIndex((section) => (section.outline_entries ?? []).includes(index));
    return unit < 0 ? null : unit;
  }, [sections]);

  const openSection = useCallback((section?: PaperSection, index?: number): void => {
    const target = section ?? sections[activeSection];
    if (target === undefined) return;
    if (view === "overview") {
      const alreadyFocused = panel === "digest";
      if (!alreadyFocused) focusRestore.current = { scroll: mainStageRef.current?.scrollTop ?? 0 };
      const count = paperMap?.layout.pages.length ?? Math.max(1, target.pages.end);
      setPageSnapshots(capturePages(sectionPages(target, count), alreadyFocused));
    }
    if (index !== undefined) setActiveSection(index);
    setMarkMode(false);
    setClarifySeed("");
    setPanel("digest");
  }, [activeSection, panel, paperMap, sections, view]);

  const closeSection = useCallback((): void => {
    const target = sections[activeSection];
    const snapshots = target === undefined ? [] : capturePages(sectionPages(target, paperMap?.layout.pages.length ?? target.pages.end), true);
    setClarifySeed("");
    setPanel(null);
    const restore = focusRestore.current;
    focusRestore.current = null;
    window.requestAnimationFrame(() => {
      if (restore !== null && mainStageRef.current !== null) mainStageRef.current.scrollTop = restore.scroll;
      const button = Array.from(document.querySelectorAll<HTMLButtonElement>(".section-boxes button"))
        .find((node) => node.dataset.sectionId === target?.id);
      button?.focus({ preventScroll: true });
      animatePages(snapshots, false);
    });
  }, [activeSection, paperMap, sections]);

  const openPassage = useCallback((target: { paperId: string; page: number; start: number; end: number; passage: string }): void => {
    selectPaper(target.paperId);
    focusRestore.current = null;
    setPanel(null);
    setTextMode("pdf");
    setView("text");
    setPdfPage(Math.max(1, target.page));
    sourceFocusNonce.current += 1;
    setSourceFocus({ paperId: target.paperId, page: target.page, start: target.start, end: target.end, passage: target.passage, nonce: sourceFocusNonce.current });
  }, [selectPaper]);

  // Reopen from the history at the saved place. A section position keeps its page, so it opens the full PDF there.
  const openAtPosition = useCallback((paperId: string, position: ReadingPosition | null): void => {
    selectPaper(paperId);
    const target = restoreTarget(position);
    if (target === null) return;
    focusRestore.current = null;
    setTextMode(target.textMode);
    setView(target.view);
    if (target.page !== null) setPdfPage(target.page);
  }, [selectPaper]);

  const openPage = useCallback((page: number): void => {
    focusRestore.current = null;
    setPdfPage(page);
    setPanel(null);
    setTextMode("pdf");
    setView("text");
  }, []);

  const openOutlineEntry = useCallback((index: number): void => {
    setActiveOutline(index);
    const unit = outlineUnit(index);
    const target = unit === null ? undefined : sections[unit];
    if (unit !== null && target !== undefined) openSection(target, unit);
    else {
      const entry = outline[index];
      if (entry !== undefined) openPage(entry.page);
    }
  }, [openPage, openSection, outline, outlineUnit, sections]);

  const openGlossary = useCallback((): void => {
    setPanel(null);
    setView("glossary");
  }, []);

  const openGradingPaper = useCallback((id: string): void => {
    requestObjectGrading(id);
    selectPaper(id);
    setPdfPage(1);
    setTextMode("pdf");
    setView("text");
  }, [selectPaper]);

  const cycleView = useCallback((delta: -1 | 1): void => {
    setPanel(null);
    const index = VIEW_ORDER.indexOf(view);
    const nextIndex = (index + delta + VIEW_ORDER.length) % VIEW_ORDER.length;
    const next = VIEW_ORDER[nextIndex] ?? view;
    if (next === "text") setTextMode("pdf");
    setView(next);
  }, [view]);

  const movePaper = useCallback(
    (delta: number): void => {
      if (library === null || selectedId === null) return;
      const paperIds = [...library.papers].sort((a, b) => a.metadata.title.localeCompare(b.metadata.title)).map((paper) => paper.id);
      const index = paperIds.indexOf(selectedId);
      const nextId = paperIds[Math.max(0, Math.min(paperIds.length - 1, index + delta))];
      if (nextId !== undefined && index >= 0) selectPaper(nextId);
    },
    [library, selectPaper, selectedId],
  );

  const previous = useCallback((): void => {
    if (view === "text" && textMode === "pdf") {
      setPdfPage((page) => Math.max(1, page - (pdfSpread ? 2 : 1)));
    }
    else movePaper(-1);
  }, [movePaper, pdfSpread, textMode, view]);
  const next = useCallback((): void => {
    if (view === "text" && textMode === "pdf") {
      setPdfPage((page) => Math.min(pdfPages, page + (pdfSpread ? 2 : 1)));
    }
    else movePaper(1);
  }, [movePaper, pdfPages, pdfSpread, textMode, view]);

  const scrollMarkdown = useCallback((delta: number): void => {
    mainStageRef.current?.scrollBy({ top: delta, behavior: "smooth" });
  }, []);
  const scrollMarkdownTo = useCallback((edge: "start" | "end"): void => {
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
    const fraction = distance === "half" ? 0.5 : 0.9;
    stage.scrollBy({ top: direction * stage.clientHeight * fraction, behavior: "smooth" });
  }, [pdfPages, pdfSpread, textMode, view]);

  const sendFeedback = useCallback(async (feedback: string): Promise<void> => {
    if (selectedId === null) throw new Error("No paper is selected");
    setError(null);
    try {
      await api.feedback(selectedId, feedback, provider);
      setNotice("Feedback queued. The reader will retry from the saved paper state.");
      await Promise.all([loadPaper(selectedId), refreshLibrary(), refreshQueue()]);
    } catch (reason: unknown) {
      const failure = reason instanceof Error ? reason : new Error("Could not queue feedback");
      setError(failure.message);
      throw failure;
    }
  }, [loadPaper, provider, refreshLibrary, refreshQueue, selectedId]);

  const refreshComponent = useCallback((component: "abstract" | "context" | "structure"): void => {
    if (selectedId === null || refreshingComponent !== null) return;
    setRefreshingComponent(component);
    setNotice(component === "structure" ? "Grouping the paper into coherent reading sections…" : component === "abstract" ? "Checking the authored abstract…" : "Researching the paper’s history and influence…");
    void api.refreshComponent(selectedId, provider, component).then((next) => {
      setPaperView((current) => current?.paper.id === next.paper.id ? next : current);
      if (component === "structure" && selectedIdRef.current === next.paper.id) setActiveSection(0);
      setNotice(component === "structure" ? "Section map refreshed." : component === "abstract" ? "Abstract refreshed." : "Historical context refreshed.");
    }).catch((reason: unknown) => setError(reason instanceof Error ? reason.message : "Refresh failed"))
      .finally(() => { setRefreshingComponent(null); void refreshQueue(); });
    void refreshQueue();
  }, [provider, refreshQueue, refreshingComponent, selectedId]);

  const onGenerationFinished = useCallback((run: GenerationRun): void => {
    setListsVersion((version) => version + 1);
    const state = run.status?.state;
    if (state === "succeeded") setNotice(`Drafted “${run.goal}”. Press g l to see it.`);
    else if (state === "over_budget") setNotice(`Stopped at the budget. What was verified is on the list: “${run.goal}”.`);
    else setError(`Drafting “${run.goal}” failed.`);
  }, []);
  const generation = useGeneration(onGenerationFinished);
  const startGeneration = generation.start;

  const runListCommand = useCallback((command: AppCommand): void => {
    const fail = (reason: unknown, fallback: string): void => setError(reason instanceof Error ? reason.message : fallback);
    const route = appRouteRef.current;
    switch (command.kind) {
      case "error":
        setError(command.message);
        return;
      case "lists":
        openRoute({ kind: "lists" });
        return;
      case "history":
        openRoute({ kind: "history" });
        return;
      case "list":
        void api.listLists({ archived: true }).then(({ lists }) => {
          const found = resolveListTitle(lists, command.title);
          if (found.kind === "found") openList(found.list.id);
          else if (found.kind === "missing") setError(`No list is titled “${command.title}”.`);
          else setError(`“${command.title}” matches ${found.matches.length} lists: ${found.matches.slice(0, 4).map((list) => list.title).join("; ")}. Type more of the title.`);
        }).catch((reason: unknown) => fail(reason, "Could not load the lists."));
        return;
      case "list-new":
        void api.createList({ title: command.title }).then((created) => {
          setListsVersion((version) => version + 1);
          setNotice(`Created “${created.list.title}”.`);
          openList(created.list.id);
        }).catch((reason: unknown) => fail(reason, "Could not create the list."));
        return;
      case "generate": {
        const into = route?.kind === "list" ? route.listId : undefined;
        setNotice(into === undefined ? "Drafting a new list. It appears under g l when done." : "Drafting proposals for this list. They wait in Review (7).");
        startGeneration({ goal: command.goal, ...(into === undefined ? {} : { into_list: into }) })
          .catch((reason: unknown) => fail(reason, "Could not start the draft."));
        return;
      }
      case "delete-list":
        void api.listLists({ archived: true }).then(async ({ lists }) => {
          // Deleting is the one command that asks for the whole title, so a typo cannot delete the wrong list.
          const exact = lists.filter((list) => list.title === command.title);
          if (exact.length !== 1 || exact[0] === undefined) {
            setError(exact.length > 1 ? `More than one list is titled “${command.title}”. Delete it from the CLI by id.` : `No list is titled exactly “${command.title}”. Type the full title after :delete-list.`);
            return;
          }
          await api.deleteList(exact[0].id);
          setListsVersion((version) => version + 1);
          setNotice(`Deleted “${exact[0].title}”.`);
          if (route?.kind === "list" && route.listId === exact[0].id) openRoute({ kind: "lists" });
        }).catch((reason: unknown) => fail(reason, "Could not delete the list."));
        return;
      case "order":
      case "verify":
        if (route?.kind !== "list") setError("Open a list first.");
        else sendListCommand(command);
        return;
      case "read-status": {
        if (route?.kind === "list") {
          sendListCommand(command);
          return;
        }
        const paperId = selectedIdRef.current;
        if (paperId === null) {
          setError("Open a paper, or select an item on a list, first.");
          return;
        }
        void api.paperWork(paperId).then(async (found) => {
          if (found.work === null) {
            setError("This paper is not linked to a Work yet, so it has no reading status. Open Sources (L) to link it.");
            return;
          }
          await api.setReadingState(found.work.id, command.status);
          setNotice(`Marked ${command.status}.`);
          window.dispatchEvent(new CustomEvent(LISTS_CHANGED_EVENT));
        }).catch((reason: unknown) => fail(reason, "Could not set the reading status."));
        return;
      }
    }
  }, [openList, openRoute, startGeneration]);

  const scan = useCallback((): void => {
    setNotice("Scanning the local vault…");
    void api
      .scan()
      .then(setLibrary)
      .catch((reason: unknown) =>
        setError(reason instanceof Error ? reason.message : "Vault scan failed"),
      );
  }, []);

  const executeCommand = useCallback((rawCommand: string): void => {
    const listCommand = parseAppCommand(rawCommand);
    if (listCommand !== null) {
      setCommandOpen(false);
      runListCommand(listCommand);
      return;
    }
    const [name = "", argument, ...extra] = rawCommand.trim().toLocaleLowerCase().split(/\s+/u);
    setCommandOpen(false);
    if (extra.length > 0) {
      setError(`Too many arguments for :${name}`);
      return;
    }
    if (selectedId === null && ["analyze", "feedback", "experiment", "supercut", "references", "refresh-abstract", "refresh-context", "refresh-structure", "abstract", "overview", "atlas", "glossary", "text", "pdf", "spread"].includes(name)) {
      setError("Open a paper before using this command.");
      return;
    }
    switch (name) {
      case "home":
        openHome();
        break;
      case "analyze": {
        const chosen = argument ?? provider;
        if (chosen !== "openrouter" && chosen !== "codex" && chosen !== "claude") {
          setError(`Unknown reader “${chosen}”. Use openrouter, codex, or claude.`);
          return;
        }
        setProvider(chosen);
        analyze(chosen);
        break;
      }
      case "queue":
        setFocusQueueFeedback(false);
        setQueueOpen(true);
        void refreshQueue();
        break;
      case "feedback":
        setFocusQueueFeedback(true);
        setQueueOpen(true);
        void refreshQueue();
        break;
      case "experiment":
        if (selectedId === null) {
          setError("Select a paper before opening the prompt lab.");
        } else {
          setExperimentOpen(true);
        }
        break;
      case "supercut":
      case "references":
        setReferenceSeed(null);
        setToolsTab(name);
        break;
      case "review":
        setReviewOpen(true);
        break;
      case "import":
        setImportOpen(true);
        break;
      case "rescan":
        scan();
        break;
      case "library":
        setSwitcherOpen((open) => !open);
        break;
      case "switch":
        setSwitcherOpen(true);
        break;
      case "refresh-abstract":
        refreshComponent("abstract");
        break;
      case "refresh-structure":
        refreshComponent("structure");
        break;
      case "abstract":
        setView("abstract");
        break;
      case "overview":
      case "atlas":
        setView("overview");
        break;
      case "glossary":
        openGlossary();
        break;
      case "text":
        setTextMode("pdf");
        setView("text");
        break;
      case "pdf":
        setTextMode("pdf");
        setView("text");
        break;
      case "spread":
        setTextMode("pdf");
        setView("text");
        setPdfSpread((spread) => !spread);
        break;
      case "ink":
        setDarkInk((value) => !value);
        break;
      case "help":
        setPanel("help");
        break;
      case "grade":
        // The next paper in the grading queue after this one; the reader enters grading on arrival.
        void gradesApi.next(selectedId ?? undefined).then((next) => {
          if (next === null) setError("Grading queue exhausted: every queued paper is complete.");
          else openGradingPaper(next.paper_id);
        }).catch((reason: unknown) => setError(reason instanceof Error ? reason.message : "Could not find the next paper to grade"));
        break;
      default:
        setError(`Unknown command :${name}`);
    }
  }, [analyze, openGlossary, openGradingPaper, openHome, provider, refreshComponent, refreshQueue, runListCommand, scan, selectedId]);

  useTabPhase({
    nativeTab: home,
    // The switcher and the command menu read Tab themselves; everywhere else
    // Tab steps through the reading phases of the current paper.
    overlayHandlesTab: home || importOpen || listOverlay || switcherOpen || commandOpen || queueOpen || sourceQuestion !== null || experimentOpen || reviewOpen || toolsTab !== null || paperView?.analysis == null || (panel === "digest" && view === "overview"),
    onCycle: (delta) => {
      setQueueOpen(false);
      cycleView(delta);
    },
  });

  useGlobalKeys({
    enabled:
      !home && !listOverlay && panel === null && sourceQuestion === null && view !== "glossary" && view !== "sources" && !importOpen && !switcherOpen && !commandOpen && !queueOpen && !experimentOpen && !reviewOpen && toolsTab === null,
    activeIndex: overviewMode === "outline" && view === "overview" ? activeOutline : activeSection,
    itemCount: overviewMode === "outline" && view === "overview" ? outline.length : sections.length,
    view,
    textMode,
    overviewMode: view === "overview" ? overviewMode : "units",
    onMove: overviewMode === "outline" && view === "overview" ? setActiveOutline : setActiveSection,
    onOpen: () => {
      if (overviewMode === "outline" && view === "overview") openOutlineEntry(activeOutline);
      else if (selectedSection !== null) openSection(selectedSection, activeSection);
    },
    onDigest: () => {
      if (overviewMode === "outline" && view === "overview") openOutlineEntry(activeOutline);
      else if (selectedSection !== null) openSection(selectedSection, activeSection);
    },
    onToggleOverviewMode: () => {
      if (outline.length === 0) {
        setNotice("This paper prints no headings, so there is no outline to show.");
        return;
      }
      setMarkMode(false);
      setOverviewMode((mode) => mode === "outline" ? "units" : "outline");
    },
    onGloss: () => Date.now() >= suppressGlossUntil.current && paperView?.analysis != null && openGlossary(),
    onHelp: () => setPanel("help"),
    onLiterature: () => { if (selectedId !== null) { setPanel(null); setView("sources"); } },
    onSearch: () => {
      pendingSourceSearch.current = true;
      setPanel(null);
      setTextMode("pdf");
      setView("text");
    },
    onOpenPicker: () => setSwitcherOpen((open) => !open),
    onToggleView: () => {
      if (view === "text" && textMode === "pdf") {
        setView("overview");
      } else {
        setTextMode("pdf");
        setView("text");
      }
    },
    onToggleMarkdown: () => {
      if (view === "text" && textMode === "markdown") {
        setTextMode("pdf");
      } else {
        setTextMode("markdown");
        setView("text");
      }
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
    onToggleAiHighlights: () => setShowAiHighlights((value) => !value),
    onToggleUserHighlights: () => setShowUserHighlights((value) => !value),
    onToggleMarkMode: () => { if (overviewMode === "units") setMarkMode((value) => !value); },
    onZoom: (delta) => setPdfZoom((value) => Math.max(0.5, Math.min(2.5, value + delta))),
    onScroll: scrollMarkdown,
    onScrollTo: scrollMarkdownTo,
    onPage: pageReader,
  });

  useEffect(() => {
    if (notice === null) return;
    const timer = window.setTimeout(() => setNotice(null), 4_000);
    return () => window.clearTimeout(timer);
  }, [notice]);

  const relatedClaims = useMemo(() => paperView?.analysis?.claims ?? [], [paperView]);
  const hasAnalysis = paperView?.analysis != null;
  const analysisGeneratedAt = paperView?.analysis?.generated_at ?? null;

  useEffect(() => {
    if (selectedId === null || !hasAnalysis) return;
    const controller = new AbortController();
    window.queueMicrotask(() => {
      if (!controller.signal.aborted) setMapLoading(true);
    });
    void api.paperMap(selectedId, controller.signal)
      .then((next) => {
        setPaperMap(next);
      })
      .catch((reason: unknown) => {
        if (!controller.signal.aborted) {
          setError(reason instanceof Error ? reason.message : "Could not align source pages");
        }
      })
      .finally(() => {
        if (!controller.signal.aborted) setMapLoading(false);
      });
    return () => controller.abort();
  }, [analysisGeneratedAt, hasAnalysis, selectedId]);

  const toggleHighlight = useCallback((start: LayoutSentence, end?: LayoutSentence): void => {
    if (selectedId === null || paperMap === null) return;
    const last = end ?? start;
    const startToken = Math.min(start.start_token, last.start_token);
    const endToken = Math.max(start.end_token, last.end_token);
    const existing = paperMap.highlights.find((highlight): highlight is Highlight =>
      highlight.origin.type === "user"
        && highlight.anchor.page === start.page
        && highlight.anchor.start_token === startToken
        && highlight.anchor.end_token === endToken,
    );
    if (existing !== undefined) {
      void api.deleteHighlight(selectedId, existing.id)
        .then(() => {
          setPaperMap((current) => current === null ? null : {
            ...current,
            highlights: current.highlights.filter((highlight) => highlight.id !== existing.id),
          });
          setNotice("Reader highlight removed from highlights.jsonl.");
        })
        .catch((reason: unknown) => {
          setError(reason instanceof Error ? reason.message : "Could not remove highlight");
        });
      return;
    }
    void api.createHighlight(selectedId, start.id, end?.id ?? null)
      .then((highlight) => {
        setPaperMap((current) => current === null ? null : {
          ...current,
          highlights: [...current.highlights, highlight],
        });
        setNotice("Reader highlight saved to highlights.jsonl.");
      })
      .catch((reason: unknown) => {
        setError(reason instanceof Error ? reason.message : "Could not save highlight");
      });
  }, [paperMap, selectedId]);

  const clarifySentence = useCallback((text: string, page: number): void => {
    if (sections.length === 0) { setSourceQuestion({ text, page }); return; }
    const index = sections.findIndex(
      (section) => page >= section.pages.start && page <= section.pages.end,
    );
    if (index >= 0) setActiveSection(index);
    setClarifySeed(text);
    setMarkMode(false);
    setPanel("digest");
  }, [sections]);

  const clarify = useCallback(
    async (
      selection: string,
      question: string,
      clarificationProvider: AnalysisProvider,
    ): Promise<Clarification> => {
      if (selectedId === null || selectedSection === null) {
        throw new Error("No section is selected");
      }
      return api.clarify(
        selectedId,
        selectedSection.id,
        selection,
        question,
        clarificationProvider,
      );
    },
    [selectedId, selectedSection],
  );

  const openGlossSection = useCallback(
    (sectionId: string): void => {
      const index = sections.findIndex((section) => section.id === sectionId);
      if (index >= 0) {
        setActiveSection(index);
        setView("overview");
        setPanel("digest");
      }
    },
    [sections],
  );

  const importRemotePdf = useCallback(async (url: string): Promise<void> => {
    setError(null);
    setNotice("Importing remote PDF into the vault…");
    try {
      const imported = await api.importPdf(url);
      setLibrary(imported.library);
      selectPaper(imported.paper.id);
      setTextMode("pdf");
      setView("text");
      setNotice(`Imported ${imported.paper.metadata.title}.`);
    } catch (reason: unknown) {
      const failure = reason instanceof Error ? reason : new Error("Could not import PDF");
      setError(failure.message);
      throw failure;
    }
  }, [selectPaper]);

  const uploadPdf = useCallback(async (file: File): Promise<void> => {
    setError(null);
    setNotice(`Uploading ${file.name}…`);
    try {
      const imported = await api.uploadPdf(file);
      setLibrary(imported.library);
      setNotice(`Added ${imported.paper.metadata.title}.`);
    } catch (reason: unknown) {
      const failure = reason instanceof Error ? reason : new Error("Could not upload PDF");
      setError(failure.message);
      throw failure;
    }
  }, []);

  const changeLibraryDirectories = useCallback(async (change: () => Promise<LibraryResponse>, notice: string): Promise<void> => {
    setError(null);
    try {
      setLibrary(await change());
      setNotice(notice);
    } catch (reason: unknown) {
      const failure = reason instanceof Error ? reason : new Error("Could not change library folders");
      setError(failure.message);
      throw failure;
    }
  }, []);

  const addLibraryDirectory = useCallback(
    (path: string) => changeLibraryDirectories(() => api.addLibraryDirectory(path), "Added the folder to your library."),
    [changeLibraryDirectories],
  );
  const removeLibraryDirectory = useCallback(
    (id: string) => changeLibraryDirectories(() => api.removeLibraryDirectory(id), "Removed the folder from your library."),
    [changeLibraryDirectories],
  );

  const markdownConverted = useCallback((): void => {
    if (selectedId === null) return;
    void Promise.all([loadPaper(selectedId), refreshLibrary()]).catch((reason: unknown) => {
      setError(reason instanceof Error ? reason.message : "Could not refresh converted paper");
    });
  }, [loadPaper, refreshLibrary, selectedId]);

  const currentPaper = paperView?.paper ??
    library?.papers.find((paper) => paper.id === selectedId) ??
    null;
  const analysis = paperView?.analysis ?? null;
  const abstractPage = analysis?.abstract_extraction?.start_page ?? analysis?.sections.find((section) => section.kind === "abstract")?.pages.start
    ?? null;
  const sectionFocused = panel === "digest" && view === "overview" && selectedSection !== null && analysis !== null && currentPaper !== null;
  const readingPdf = !home && paperView !== null && (sectionFocused || (view === "text" && textMode === "pdf"));

  useLayoutEffect(() => {
    if (!readingPdf) return;
    // Start each reading context at its fitted size.
    setPdfZoom(1);
  }, [readingPdf, sectionFocused, selectedId]);
  const listPageKeys = !importOpen && !switcherOpen && !commandOpen && !queueOpen && panel === null && !experimentOpen && toolsTab === null && !listOverlay;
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
      else if (target?.closest(".notes-panel, .pdf-source-tools, .section-figure-links, .section-figure-view header") != null) return;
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
  }, [view, textMode, panel]);
  useEffect(() => {
    const onReaderKey = (event: KeyboardEvent) => {
      if (document.querySelector(".import-pdf-dialog") !== null) return;
      if (event.defaultPrevented || event.isComposing || event.ctrlKey || event.metaKey || event.altKey) return;
      if (document.querySelector("[data-list-overlay]") !== null) return;
      const target = event.target instanceof Element ? event.target : null;
      if (target?.closest(".notes-panel") != null) return;
      if (document.querySelector('.pdf-reader[data-link-hints="true"], .pdf-reader[data-object-grading="true"]') !== null) return;
      if (reviewOpen && event.key !== "Escape" && event.key !== "q") return;
      if (event.key === "/" && !isEditableTarget(event.target) && !home && !readingPdf && panel === null && !commandOpen && !switcherOpen && !queueOpen && !experimentOpen && toolsTab === null) {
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
      // Close one layer only. Local source/digest selection gets first refusal.
      let close: (() => void) | null = null;
      if (commandOpen) close = () => setCommandOpen(false);
      else if (switcherOpen) close = () => setSwitcherOpen(false);
      else if (queueOpen) close = () => setQueueOpen(false);
      else if (sourceQuestion !== null) close = () => setSourceQuestion(null);
      else if (view === "sources" && selectedId !== null) close = () => {
        // The Work panel closes first; the Sources tab closes on the next press.
        const overlay = document.querySelector('.literature-graph[data-work-open="true"], .literature-graph[data-ramp-open="true"]');
        if (overlay !== null && !overlay.dispatchEvent(new CustomEvent(LITERATURE_QUIT_EVENT, { cancelable: true }))) return;
        setView("text");
      };
      else if (experimentOpen) close = () => setExperimentOpen(false);
      else if (reviewOpen) close = () => {
        // The panel may first close its issue form or leave a text field.
        const node = document.querySelector(".review-panel");
        if (node === null || node.dispatchEvent(new CustomEvent("review-quit", { cancelable: true }))) setReviewOpen(false);
      };
      else if (toolsTab !== null) close = () => setToolsTab(null);
      else if (panel === "help") close = () => setPanel(null);
      else {
        const quitLocal = (selector: string, name: string) => {
          const node = document.querySelector(selector);
          let handled = false;
          if (node !== null) flushSync(() => { handled = !node.dispatchEvent(new CustomEvent(name, { cancelable: true })); });
          return handled;
        };
        if (quitLocal(".section-figure-view", "figure-quit")
          || quitLocal('.pdf-reader[data-source-local-mode="true"], .pdf-reader[data-key-prefix="g"]', "source-quit")
          || quitLocal('.context-panel[data-local-selection="true"]', "digest-quit")) {
          event.preventDefault(); event.stopImmediatePropagation(); return;
        }
        if (markMode) close = () => setMarkMode(false);
        else if (notesOpen) close = () => { requestNotesClose(); };
        else if (sectionFocused) close = closeSection;
        else if (panel !== null) close = () => setPanel(null);
        else if (!home && analysis !== null && view !== "overview") close = () => setView("overview");
        else if (!home) close = () => openHome();
      }
      if (close !== null) { event.preventDefault(); event.stopImmediatePropagation(); flushSync(close); }
    };
    window.addEventListener("keydown", onReaderKey, true);
    return () => window.removeEventListener("keydown", onReaderKey, true);
  }, [analysis, closeSection, commandOpen, experimentOpen, home, markMode, notesOpen, openHome, openNotes, panel,
    queueOpen, readingPdf, requestNotesClose, reviewOpen, sectionFocused, selectedId, sourceQuestion, switcherOpen, toolsTab, view]);

  return (
    <div className={`app-shell ${home ? "is-home" : ""} ${notesOpen ? "has-notes" : ""} ${readingPdf ? "is-reading" : ""} ${sectionFocused ? "has-section-focus" : ""}`} style={{ "--topbar-height": `${topbarHeight}px` } as CSSProperties}>
      {importOpen && <ImportPdfDialog onClose={() => setImportOpen(false)} onImport={importRemotePdf} />}
      {readingPdf && <button className="reader-reveal" type="button" aria-label="Show reader controls (T)" onFocus={() => setToolbarPeek(true)} onClick={() => { setToolbarPinned((value) => !value); setToolbarPeek(false); }} />}
      <div className="workspace">
        <header className="topbar" ref={topbarRef} hidden={!toolbarVisible}
          onFocusCapture={() => setToolbarPeek(true)} onBlurCapture={(event) => {
            const next = event.relatedTarget;
            if (!event.currentTarget.contains(next) && !(next instanceof Element && next.closest(".notes-panel, .pdf-source-tools, .section-figure-links, .section-figure-view") !== null)) setToolbarPeek(false);
          }}>
          <nav className="workspace-navigation" aria-label="Library navigation">
            <button type="button" aria-label="Lysilogy home" title="Home" onClick={() => openHome()}>⌂</button>
            <button type="button" aria-label="Find a paper (F1)" title="Find a paper (F1 / F10)" onClick={() => setSwitcherOpen(true)}>⌕</button>
          </nav>
          {home ? <span className="home-topbar-label">{library?.name ?? "Library"}</span> : <div className="view-switch" role="group" aria-label="Reader view">
            {analysis === null ? <>
              <button type="button" className={textMode === "pdf" ? "is-active" : ""} onClick={() => setTextMode("pdf")}>PDF</button>
              <button type="button" className={textMode === "markdown" ? "is-active" : ""} onClick={() => setTextMode("markdown")}>Text</button>
            </> : <>
            <button
              type="button"
              className={view === "abstract" ? "is-active" : ""}
              aria-current={view === "abstract" ? "page" : undefined}
              onClick={() => {
                setPanel(null);
                setView("abstract");
              }}
            >
              Abstract
            </button>
            <button
              type="button"
              className={view === "overview" ? "is-active" : ""}
              aria-current={view === "overview" ? "page" : undefined}
              onClick={() => {
                setPanel(null);
                setView("overview");
              }}
            >
              Overview
            </button>
            <button
              type="button"
              className={view === "glossary" ? "is-active" : ""}
              aria-current={view === "glossary" ? "page" : undefined}
              onClick={openGlossary}
            >
              Glossary
            </button>
            <button
              type="button"
              className={view === "text" ? "is-active" : ""}
              aria-current={view === "text" ? "page" : undefined}
              onClick={() => {
                setPanel(null);
                setTextMode("pdf");
                setView("text");
              }}
            >
              Text
            </button>
            </>}
            <button
              type="button"
              className={view === "sources" ? "is-active" : ""}
              aria-current={view === "sources" ? "page" : undefined}
              onClick={() => {
                setPanel(null);
                setView("sources");
              }}
            >
              Sources
            </button>
          </div>}
          <div className="topbar-actions">
            {!home && <button className="queue-button notes-toggle" type="button" aria-pressed={notesOpen} title="Markdown notes (E)" onClick={() => { if (notesOpen) requestNotesClose(); else openNotes(); }}>Notes <kbd>E</kbd></button>}
            {readingPdf && <button className="queue-button toolbar-pin" type="button" aria-pressed={toolbarPinned} title="Pin reader controls (T)" onClick={() => { setToolbarPinned((value) => !value); setToolbarPeek(false); }}>Pin <kbd>T</kbd></button>}

            {home ? <>
              <button className="queue-button" type="button" onClick={scan}>Rescan</button>
              <button className={`queue-button ${queueHasActive ? "has-work" : ""}`} type="button" onClick={() => { setQueueOpen(true); void refreshQueue(); }}>Queue <kbd>Q</kbd></button>
            </> : paperView === null ? <span className="current-paper-label">Opening paper…</span> : analysis !== null && currentPaper !== null ? <span className="current-paper-label" title={`${currentPaper.metadata.authors.join(", ")} — ${currentPaper.metadata.year ?? ""} — ${currentPaper.metadata.title}`}>
              {currentPaper.metadata.authors.length > 2 ? `${currentPaper.metadata.authors[0]} et al.` : currentPaper.metadata.authors.join(" & ")}
              {currentPaper.metadata.year == null ? "" : ` — ${currentPaper.metadata.year}`} — {currentPaper.metadata.title}
            </span> : <>
            <label className="provider-select">
              <span>Reader</span>
              <select value={provider} onChange={(event) => setProvider(event.target.value as AnalysisProvider)}>
                <option value="openrouter">OpenRouter</option>
                <option value="codex">Codex</option>
                <option value="claude">Claude</option>
              </select>
            </label>
            <button
              className="analyze-button"
              type="button"
              onClick={() => analyze()}
              disabled={processing}
            >
              {processing ? (
                <><span className="loader" /> Reading</>
              ) : (
                <>{analysisNeedsRefresh ? "Refresh" : "Analyze"} </>
              )}
            </button>
            </>}
          </div>
        </header>

        <main className="main-stage" ref={mainStageRef} tabIndex={-1} inert={sectionFocused} aria-hidden={sectionFocused || undefined}>
          {loading && appRoute === null && (
            <div className="center-state"><span className="loader large" /><p>Opening the vault…</p></div>
          )}
          {home && appRoute?.kind === "lists" && <ListsPage
            keyboardEnabled={listPageKeys} onOpenList={(id) => openList(id)} onHome={() => openHome()}
            reloadToken={listsVersion} onNotice={setNotice} onError={setError} />}
          {home && appRoute?.kind === "list" && <ListPage
            key={appRoute.listId} listId={appRoute.listId} view={appRoute.view} keyboardEnabled={listPageKeys}
            reloadToken={listsVersion}
            onView={(next) => openRoute({ kind: "list", listId: appRoute.listId, view: next }, "replace")}
            onBack={() => openRoute({ kind: "lists" })}
            onOpenPaper={(id) => selectPaper(id)} />}
          {home && appRoute?.kind === "history" && <HistoryPage
            keyboardEnabled={listPageKeys} papers={library?.papers ?? []} onOpenPaper={openAtPosition}
            onOpenList={(id) => openList(id)} onAddToList={setPickerTarget} onNotice={setNotice} onError={setError} />}
          {!loading && home && appRoute === null && <HomePage papers={library?.papers ?? []}
            darkInk={darkInk} onToggleInk={() => setDarkInk((value) => !value)}
            query={homeQuery} onQuery={setHomeQuery} onSelect={selectPaper} activeId={homeActiveId} onActive={setHomeActiveId}
            keyboardEnabled={!importOpen && !switcherOpen && !commandOpen && !queueOpen && panel === null && !experimentOpen && !reviewOpen && toolsTab === null}
            onImport={() => setImportOpen(true)} onUpload={uploadPdf} directories={library?.directories ?? []}
            onAddDirectory={addLibraryDirectory} onRemoveDirectory={removeLibraryDirectory} />}
          {!loading && !home && paperView === null && <div className="center-state"><span className="loader large" /><p>Opening paper…</p></div>}
          {!home && currentPaper !== null && paperView !== null && (
            <>
              {view === "abstract" && <PaperHeading
                metadata={currentPaper.metadata}
                memberships={memberships}
                onOpenList={(id) => openList(id)}
                onMembership={() => setMembershipTarget({ paperId: currentPaper.id, title: currentPaper.metadata.title })}
              />}

              {view === "abstract" && analysis !== null ? (
                <AbstractView
                  analysis={analysis}
                  paperId={selectedId}
                  abstractPage={abstractPage}
                  onRefresh={refreshComponent}
                  refreshing={refreshingComponent}
                  onOpenPage={openPage}
                  onOpenPaper={(id) => selectPaper(id)}
                  onContinue={() => setView("overview")}
                />
              ) : view === "overview" && analysis !== null ? (
                <SectionAtlas
                  analysis={analysis}
                  activeIndex={activeSection}
                  onOpen={openSection}
                  mode={overviewMode}
                  onMode={(mode) => { setMarkMode(false); setOverviewMode(mode); }}
                  activeOutline={activeOutline}
                  onOpenOutline={openOutlineEntry}
                  onOpenPage={openPage}
                  sourceUrl={api.source(selectedId)}
                  paperTitle={currentPaper.metadata.title}
                  paperMap={paperMap}
                  mapLoading={mapLoading}
                  darkInk={darkInk}
                  showAi={showAiHighlights}
                  showUser={showUserHighlights}
                  markMode={markMode}
                  onShowAi={() => setShowAiHighlights((value) => !value)}
                  onShowUser={() => setShowUserHighlights((value) => !value)}
                  onMarkMode={() => setMarkMode((value) => !value)}
                  onToggleHighlight={toggleHighlight}
                  onClarifySentence={clarifySentence}
                />
              ) : view === "glossary" && analysis !== null ? (
                <GlossaryView
                  entries={analysis.glossary}
                  onBack={() => setView("overview")}
                  onSection={openGlossSection}
                />
              ) : view === "sources" ? (
                <LiteratureGraph
                  key={selectedId}
                  embedded
                  paperId={selectedId}
                  paperTitle={currentPaper.metadata.title}
                  onClose={() => setView("text")}
                  onOpenPassage={openPassage}
                  onOpenPaper={(id) => selectPaper(id)}
                />
              ) : (
                <section className="text-view" aria-label="Full paper text">
                  {textMode === "markdown" ? (
                    <MarkdownReader
                      key={selectedId}
                      paperId={selectedId}
                      title={currentPaper.metadata.title}
                      onConverted={markdownConverted}
                      onOpenPage={openPage}
                    />
                  ) : (
                    <PdfReader
                      key={selectedId}
                      toolbarVisible={toolbarVisible}
                      url={api.source(selectedId)}
                      title={currentPaper.metadata.title}
                      page={pdfPage}
                      zoom={pdfZoom}
                      darkInk={darkInk}
                      spread={pdfSpread}
                      keyboardEnabled={!listOverlay && panel === null && sourceQuestion === null && !importOpen && !switcherOpen && !commandOpen && !queueOpen && !experimentOpen && !reviewOpen && toolsTab === null}
                      onZoom={(delta) => setPdfZoom((value) => Math.max(.5, Math.min(2.5, value + delta)))}
                      onOpenPaper={openGradingPaper}
                      onPage={setPdfPage}
                      onPageCount={setPdfPages}
                      sourceFocus={sourceFocus !== null && sourceFocus.paperId === selectedId ? sourceFocus : undefined}
                      onGloss={() => Date.now() >= suppressGlossUntil.current && paperView.analysis != null && openGlossary()}
                      onToggleInk={() => setDarkInk((value) => !value)}
                      onToggleSpread={() => setPdfSpread((spread) => !spread)}
                      onClarifySelection={clarifySentence}
                      onSaveReference={(text, page) => {
                        setReferenceSeed({ text, page });
                        setToolsTab("references");
                      }}
                    />
                  )}
                </section>
              )}
            </>
          )}
        </main>

      </div>

      {sectionFocused ? (
        <SectionFocus key={`${currentPaper.id}:${selectedSection.id}`} url={api.source(currentPaper.id)} title={currentPaper.metadata.title}
          toolbarVisible={toolbarVisible}
          analysis={analysis} section={selectedSection} index={activeSection} paperMap={paperMap} darkInk={darkInk}
          keyboardEnabled={!listOverlay && !importOpen && !switcherOpen && !commandOpen && !queueOpen && !experimentOpen && !reviewOpen && toolsTab === null && sourceQuestion === null}
          snapshots={pageSnapshots} onToggleInk={() => setDarkInk((value) => !value)} onSection={openSection} onClose={closeSection}
          onFullPaper={openPage} onClarify={clarifySentence}
          onSaveReference={(text, page) => { setReferenceSeed({ text, page }); setToolsTab("references"); }}
          digest={(onPage, keyboardEnabled, navigation) => <DigestPanel key={`${selectedSection.id}:${clarifySeed}`} navigation={navigation}
            section={selectedSection} claims={relatedClaims} initialSelection={clarifySeed} keyboardEnabled={keyboardEnabled && !commandOpen && !queueOpen && !experimentOpen && !reviewOpen && toolsTab === null}
            onClose={closeSection} onGloss={openGlossary} onOpenPage={onPage} onClarify={clarify} />}
        />
      ) : panel === "digest" && selectedSection !== null ? (
        <DigestPanel key={`${selectedSection.id}:${clarifySeed}`} section={selectedSection} claims={relatedClaims}
          initialSelection={clarifySeed} onClose={() => { setClarifySeed(""); setPanel(null); }}
          onGloss={openGlossary} onOpenPage={openPage} onClarify={clarify} />
      ) : null}
      {notesOpen && selectedId !== null && <NotesPanel key={selectedId} paperId={selectedId} onClose={closeNotes} onFocusReader={focusReaderPane} />}
      {sourceQuestion !== null && selectedId !== null && <PassageQuestion key={`${selectedId}:${sourceQuestion.page}:${sourceQuestion.text}`}
        paperId={selectedId} text={sourceQuestion.text} page={sourceQuestion.page} provider={provider}
        onClose={() => { setSourceQuestion(null); mainStageRef.current?.querySelector<HTMLElement>(".pdf-reader")?.focus(); }} />}
      {panel === "help" && <HelpOverlay onClose={() => setPanel(null)} />}
      {switcherOpen && (
        <PaperSwitcher
          papers={library?.papers ?? []}
          selectedId={selectedId}
          onClose={() => setSwitcherOpen(false)}
          onSelect={selectFromSwitcher}
        />
      )}
      {commandOpen && (
        <CommandMenu onClose={() => setCommandOpen(false)} onExecute={executeCommand} />
      )}
      {pickerTarget !== null && (
        <ListPicker
          target={pickerTarget}
          onClose={() => setPickerTarget(null)}
          onDone={(message) => {
            setPickerTarget(null);
            setNotice(message);
          }}
        />
      )}
      {membershipTarget !== null && (
        <ListMembership
          target={membershipTarget}
          onClose={() => setMembershipTarget(null)}
          onOpenList={(id) => openList(id)}
          onChanged={() => setMembershipsVersion((version) => version + 1)}
        />
      )}
      {generation.run !== null && (
        <GenerationStrip run={generation.run} onOpenList={(id) => { generation.dismiss(); openList(id); }} onDismiss={generation.dismiss} />
      )}
      {queueOpen && (
        <QueuePanel
          queue={queue}
          selectedPaperId={selectedId}
          provider={provider}
          hasAnalysis={hasAnalysis}
          focusFeedback={focusQueueFeedback}
          onClose={() => {
            setFocusQueueFeedback(false);
            setQueueOpen(false);
          }}
          onSelectPaper={(id) => {
            setFocusQueueFeedback(false);
            setQueueOpen(false);
            selectPaper(id);
          }}
          onFeedback={sendFeedback}
        />
      )}
      {experimentOpen && selectedId !== null && (
        <ExperimentPanel
          paperId={selectedId}
          provider={provider}
          onClose={() => setExperimentOpen(false)}
        />
      )}
      {reviewOpen && (
        <ReviewPanel key={selectedId ?? "home"} paperId={selectedId} onClose={() => setReviewOpen(false)} onOpenPaper={(id) => selectPaper(id)} />
      )}

      {toolsTab !== null && selectedId !== null && (
        <ReaderToolsPanel
          key={selectedId}
          paperId={selectedId}
          title={currentPaper?.metadata.title ?? "Paper"}
          papers={library?.papers ?? []}
          provider={provider}
          initialTab={toolsTab}
          seed={referenceSeed}
          onClose={closeReaderTools}
          onLibraryChanged={refreshLibrary}
          onSource={(id, page) => {
            setToolsTab(null);
            selectPaper(id);
            setView("text");
            setTextMode("pdf");
            setPdfPage(page);
          }}
        />
      )}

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
