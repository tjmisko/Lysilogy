import { flushSync } from "react-dom";
import { PdfSourceLineNumbers, PdfSourceMarks } from "./PdfSourceMarks";
import { usePdfLinkHints } from "./PdfLinkHints";
import { usePdfSourceTools, type SourceMark } from "./PdfSourceTools";
import { overlappingHighlights, wordsInRects, type WordRange } from "../lib/pageIndex";
import { visiblePdfPage } from "../lib/pdfViewport";
import { pdfVisualBounds } from "../lib/pdfVisualBounds";
import { handleNotesPaneKey } from "../lib/notesPaneKeys";
import { historyPageReached } from "../hooks/useHistoryCapture";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  type PDFDocumentProxy,
  type PageViewport,
  type RenderTask,
  type TextLayerImages,
} from "pdfjs-dist";
import { usePdfDocument } from "../hooks/usePdfDocument";
import type { CopyId, Highlight, TextRect } from "../types";
import { TextLayerBuilder } from "pdfjs-dist/web/pdf_viewer.mjs";

export type PdfSelectionEndpoint = {
  page: number;
  itemIndex: number;
  offset: number;
};

export type PdfSelectionRect = {
  page: number;
  xMin: number;
  yMin: number;
  xMax: number;
  yMax: number;
};

export type PdfTextSelection = {
  text: string;
  pages: number[];
  start: PdfSelectionEndpoint | null;
  end: PdfSelectionEndpoint | null;
  rects: PdfSelectionRect[];
};

type PdfReaderProps = {
  copy: CopyId;
  url: string;
  title: string;
  /** The copy's highlights, drawn over the text. */
  highlights: readonly Highlight[];
  /** Create a highlight over `range`, or delete the reader's highlights it overlaps. */
  onToggleHighlight: (range: WordRange) => void;
  page: number;
  zoom: number;
  darkInk: boolean;
  spread: boolean;
  onPage: (page: number) => void;
  onPageCount: (count: number) => void;
  onToggleInk: () => void;
  onToggleSpread: () => void;
  onZoom?: (delta: number) => void;
  onGloss?: () => void;
  keyboardEnabled?: boolean;
  toolbarVisible?: boolean;
  /** Only these pages, as when one logical unit is read on its own. */
  pageRange?: { first: number; last: number };
};

type PdfPageCanvasProps = {
  document: PDFDocumentProxy;
  page: number;
  slotWidth: number;
  slotHeight: number;
  fit: "width" | "height";
  visualFit: boolean;
  zoom: number;
  darkInk: boolean;
  pageCount: number;
  onError: (message: string) => void;
  onTextLayer: (page: number, viewport: PageViewport | null, hasText: boolean) => void;
  lazy?: boolean;
  sourceMarks: SourceMark[];
  sourceText: string;
  sourceDimensions?: { width: number; height: number };
};

type SelectionState = {
  value: PdfTextSelection;
  /** The selection on each page, in that page's points from its top left, for word lookup. */
  pageRects: { page: number; rect: TextRect }[];
  menuLeft: number;
  menuTop: number;
};

function selectionEndpoint(node: Node, offset: number): PdfSelectionEndpoint | null {
  const element = node instanceof Element ? node : node.parentElement;
  if (element === null) return null;
  const textItem = element.closest<HTMLElement>("[data-text-index]");
  const textLayer = element.closest<HTMLElement>(".pdf-text-layer");
  if (textItem === null || textLayer === null) return null;
  const page = Number(textLayer.dataset.page);
  const itemIndex = Number(textItem.dataset.textIndex);
  if (!Number.isInteger(page) || !Number.isInteger(itemIndex)) return null;
  const textLength = textItem.textContent.length;
  const itemOffset = node.nodeType === Node.TEXT_NODE ? offset : offset === 0 ? 0 : textLength;
  return { page, itemIndex, offset: Math.max(0, Math.min(textLength, itemOffset)) + Number(textItem.dataset.textOffset ?? 0) };
}

function selectionText(selection: Selection): string {
  return selection
    .toString()
    .replace(/[\t\f\v ]+/gu, " ")
    .replace(/ *\n */gu, "\n")
    .trim();
}

function PdfPageCanvas({
  document,
  page,
  slotWidth,
  slotHeight,
  fit,
  visualFit,
  zoom,
  darkInk,
  pageCount,
  onError,
  onTextLayer,
  lazy = false,
  sourceMarks,
  sourceText,
  sourceDimensions,
}: PdfPageCanvasProps) {
  const frameRef = useRef<HTMLElement>(null);
  const [visible, setVisible] = useState(!lazy);
  const surfaceRef = useRef<HTMLDivElement>(null);
  const windowRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const textLayerRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (visible || frameRef.current === null) return;
    const observer = new IntersectionObserver((entries) => {
      if (entries.some((entry) => entry.isIntersecting)) setVisible(true);
    }, { root: frameRef.current.closest(".pdf-viewport"), rootMargin: "700px" });
    observer.observe(frameRef.current);
    return () => observer.disconnect();
  }, [visible]);

  useEffect(() => {
    const surface = surfaceRef.current;
    const pageWindow = windowRef.current;
    const canvas = canvasRef.current;
    const textLayerContainer = textLayerRef.current;
    if (!visible || surface === null || pageWindow === null || canvas === null || textLayerContainer === null) return;
    const controller = new AbortController();
    let renderTask: RenderTask | null = null;
    let textLayer: TextLayerBuilder | null = null;
    textLayerContainer.replaceChildren();
    textLayerContainer.removeAttribute("data-text-ready");
    canvas.removeAttribute("data-rendered");
    onTextLayer(page, null, false);

    void document
      .getPage(page)
      .then(async (pdfPage) => {
        if (controller.signal.aborted) return;
        const base = pdfPage.getViewport({ scale: 1 });
        const measured = visualFit ? await pdfVisualBounds(pdfPage) : null;
        controller.signal.throwIfAborted();
        const visual = measured ?? { x_min: 0, y_min: 0, x_max: 1, y_max: 1 };
        surface.dataset.pdfWidth = String(base.width);
        surface.dataset.pdfHeight = String(base.height);
        const fitWidth = (visual.x_max - visual.x_min) * base.width;
        const fitHeight = (visual.y_max - visual.y_min) * base.height;
        const host = frameRef.current?.closest<HTMLElement>(".pdf-viewport");
        const caption = frameRef.current?.querySelector("figcaption");
        const hostStyle = host === null || host === undefined ? null : getComputedStyle(host);
        const captionStyle = caption == null ? null : getComputedStyle(caption);
        const verticalSpacing = hostStyle === null ? 40
          : parseFloat(hostStyle.paddingTop) + parseFloat(hostStyle.paddingBottom)
            + (caption?.getBoundingClientRect().height ?? 0)
            + parseFloat(captionStyle?.marginTop ?? "0") + parseFloat(captionStyle?.marginBottom ?? "0");
        const fitScale = Math.max(0.1, fit === "height"
          ? (slotHeight - verticalSpacing) / fitHeight : (slotWidth - 28) / fitWidth);
        const viewport = pdfPage.getViewport({ scale: fitScale * zoom });
        const renderLeft = visual.x_min * viewport.width, renderTop = visual.y_min * viewport.height;
        const renderWidth = (visual.x_max - visual.x_min) * viewport.width;
        const renderHeight = (visual.y_max - visual.y_min) * viewport.height;
        const pixelRatio = Math.min(window.devicePixelRatio || 1, 2);
        const context = canvas.getContext("2d", { alpha: false });
        if (context === null) throw new Error("Canvas rendering is unavailable");

        surface.style.width = `${viewport.width}px`;
        surface.style.height = `${viewport.height}px`;
        // Clip only the surrounding paper. The surface and all text/highlight
        // coordinates retain their original geometry inside this window.
        pageWindow.style.width = `${renderWidth}px`;
        pageWindow.style.height = `${renderHeight}px`;
        surface.style.left = `${-renderLeft}px`;
        surface.style.top = `${-renderTop}px`;
        surface.style.setProperty("--total-scale-factor", String(viewport.scale));
        // Allocate only visible pixels, even when a sparse page fits at a large scale.
        canvas.width = Math.ceil(renderWidth * pixelRatio);
        canvas.height = Math.ceil(renderHeight * pixelRatio);
        canvas.style.width = `${renderWidth}px`;
        canvas.style.height = `${renderHeight}px`;
        canvas.style.left = `${renderLeft}px`;
        canvas.style.top = `${renderTop}px`;
        if (visualFit) canvas.dataset.pageCrop = JSON.stringify({ x: visual.x_min, y: visual.y_min,
          width: visual.x_max - visual.x_min, height: visual.y_max - visual.y_min });
        else delete canvas.dataset.pageCrop;
        textLayerContainer.style.width = `${viewport.width}px`;
        textLayerContainer.style.height = `${viewport.height}px`;
        textLayerContainer.style.left = "0px";
        textLayerContainer.style.top = "0px";
        // Render directly into the visible window of the canvas, so no hidden paper is drawn.
        context.save();

        renderTask = pdfPage.render({
          canvas,
          canvasContext: context,
          viewport,
          transform: [pixelRatio, 0, 0, pixelRatio, -renderLeft * pixelRatio, -renderTop * pixelRatio],
        });
        textLayer = new TextLayerBuilder({
          pdfPage,
          abortSignal: controller.signal,
        });
        textLayer.div.classList.add("pdf-text-layer");
        textLayer.div.dataset.page = String(page);
        textLayer.div.setAttribute("aria-label", `Selectable text for page ${page}`);
        textLayerContainer.append(textLayer.div);
        await Promise.all([
          renderTask.promise,
          textLayer.render({
            viewport,
            images: undefined as unknown as TextLayerImages,
          }),
        ]);
        controller.signal.throwIfAborted();
        context.restore();
        canvas.dataset.rendered = "true";

        const textDivs = Array.from(textLayer.div.querySelectorAll<HTMLElement>("span"));
        textDivs.forEach((textDiv, index) => {
          textDiv.dataset.textIndex = String(index);
        });
        const hasText = Array.from(textLayer.div.querySelectorAll("span")).some((textDiv) => textDiv.textContent.trim().length > 0);
        textLayerContainer.dataset.textReady = "true";
        onTextLayer(page, viewport, hasText);
      })
      .catch((reason: unknown) => {
        if (!controller.signal.aborted && reason instanceof Error &&
          reason.name !== "RenderingCancelledException" && reason.name !== "AbortException") {
          onError(reason.message);
        }
      });
    return () => {
      controller.abort();
      renderTask?.cancel();
      textLayer?.cancel();
      onTextLayer(page, null, false);
    };
  }, [document, fit, onError, onTextLayer, page, slotHeight, slotWidth, visible, visualFit, zoom]);

  const pageWidth = sourceDimensions?.width ?? 612;
  const pageHeight = sourceDimensions?.height ?? 792;
  const placeholderScale = Math.max(.1, fit === "height" ? (slotHeight - 40) / pageHeight : (slotWidth - 28) / pageWidth) * zoom;

  return (
    <figure className="pdf-page-frame" ref={frameRef} data-pdf-page={page}>
      {/* Placeholder dimensions must never overwrite a rendered canvas's window. */}
      <div className="pdf-page-window" ref={windowRef} style={lazy && !visible ? {
        width: pageWidth * placeholderScale,
        aspectRatio: `${pageWidth} / ${pageHeight}`,
      } : undefined}>
        <div className="pdf-page-surface" ref={surfaceRef}>
          <canvas
            ref={canvasRef}
            className={darkInk ? "pdf-canvas dark-ink" : "pdf-canvas"}
            aria-label={`Page ${page} of ${pageCount}`}
          />
          <PdfSourceMarks marks={sourceMarks} text={sourceText} page={page} width={pageWidth} height={pageHeight} />
          <div
            ref={textLayerRef}
            className="pdf-text-layer-host"
            data-page={page}
          />
        </div>
      </div>
      <PdfSourceLineNumbers marks={sourceMarks} page={page} width={pageWidth} height={pageHeight} />
      <figcaption>{page}</figcaption>
    </figure>
  );
}

export function PdfReader({
  copy,
  url,
  title,
  highlights,
  onToggleHighlight,
  page,
  zoom,
  darkInk,
  spread,
  onPage,
  onPageCount,
  onToggleInk,
  onToggleSpread,
  onZoom,
  onGloss,
  keyboardEnabled = true,
  toolbarVisible = true,
  pageRange,
}: PdfReaderProps) {
  const { document: pdfDocument, loading, error: loadError } = usePdfDocument(url);
  const [error, setError] = useState<string | null>(null);
  const [containerWidth, setContainerWidth] = useState(900);
  const [containerHeight, setContainerHeight] = useState(650);
  const [fit, setFit] = useState<"width" | "height">("height");
  const [visualFit, setVisualFit] = useState(false);
  const [flow, setFlow] = useState<"paged" | "continuous">("paged");
  const [axis, setAxis] = useState<"vertical" | "horizontal">("vertical");
  const [selectionState, setSelectionState] = useState<SelectionState | null>(null);
  const [copyLabel, setCopyLabel] = useState("Copy");
  const [readingPage, setReadingPage] = useState(page);
  const readerRef = useRef<HTMLElement>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  const viewportsRef = useRef(new Map<number, PageViewport>());
  const pendingG = useRef<number | null>(null);
  const clearPendingG = useCallback(() => {
    if (pendingG.current !== null) window.clearTimeout(pendingG.current);
    pendingG.current = null;
    readerRef.current?.removeAttribute("data-key-prefix");
  }, []);
  const handleRenderError = useCallback((message: string): void => setError(message), []);

  useEffect(() => {
    const node = containerRef.current;
    if (node === null) return;
    const update = (): void => { setContainerWidth(node.clientWidth); setContainerHeight(node.clientHeight); };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(node);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    if (pdfDocument !== null) onPageCount(pdfDocument.numPages);
  }, [onPageCount, pdfDocument]);

  const pageCount = pdfDocument?.numPages ?? 1;
  const step = flow === "paged" && spread ? 2 : 1;
  const firstPage = Math.max(1, Math.min(pageCount, pageRange?.first ?? 1));
  const lastPage = Math.max(firstPage, Math.min(pageCount, pageRange?.last ?? pageCount));
  const availablePages = useMemo(
    () => Array.from({ length: lastPage - firstPage + 1 }, (_, index) => firstPage + index),
    [firstPage, lastPage],
  );
  const visiblePages = flow === "continuous" ? availablePages : step === 2 && page < lastPage ? [page, page + 1] : [page];
  const slotWidth = step === 2 ? Math.max(160, (containerWidth - 36) / 2) : containerWidth;
  const lastVisiblePage = visiblePages[visiblePages.length - 1] ?? page;
  const sourceTools = usePdfSourceTools({ url, copy, highlights, page, root: readerRef, markPages: flow === "paged" ? visiblePages : [readingPage - 1, readingPage, readingPage + 1, page], prefetchReady: pdfDocument !== null, onPage, onToggleHighlight });
  const sourceKey = sourceTools.onKey;
  const sourceQuit = sourceTools.quit;
  const linkHints = usePdfLinkHints({ url, page, document: pdfDocument, root: readerRef, enabled: keyboardEnabled,
    context: `${flow}:${axis}:${fit}:${visualFit}:${zoom}:${containerWidth}:${containerHeight}`,
    loadIndex: sourceTools.loadIndex, onPage });
  const linkKey = linkHints.onKey;
  const linkActive = linkHints.active;
  const linkQuit = linkHints.quit;
  const linkOwnsPageJump = linkHints.ownsPageJump;

  // The page in view counts as reached once per visit and is the position saved for a reopen.
  const shownPage = flow === "continuous" ? readingPage : page;
  useEffect(() => historyPageReached(shownPage), [shownPage]);

  useEffect(() => {
    if (flow !== "continuous") return;
    const host = containerRef.current;
    if (host == null) return;
    const update = () => {
      const visible = visiblePdfPage(host);
      if (visible !== null) setReadingPage(visible);
    };
    host.addEventListener("scroll", update, { passive: true });
    return () => host.removeEventListener("scroll", update);
  }, [flow]);

  useEffect(() => {
    if (flow !== "continuous" || pdfDocument === null) return;
    // Following a link reveals its exact coordinates after rendering. A generic
    // page-start scroll must not race that reveal or undo it on an already drawn page.
    if (linkOwnsPageJump(page)) return;
    const frame = window.requestAnimationFrame(() => {
      const host = containerRef.current;
      const target = readerRef.current?.querySelector<HTMLElement>(`[data-pdf-page="${page}"]`);
      if (host == null || target == null) return;
      if (axis === "vertical") host.scrollTop += target.getBoundingClientRect().top - host.getBoundingClientRect().top - 12;
      else host.scrollLeft += target.getBoundingClientRect().left - host.getBoundingClientRect().left - 12;
    });
    return () => window.cancelAnimationFrame(frame);
  }, [axis, flow, linkOwnsPageJump, page, pdfDocument]);

  const changeFit = useCallback((next: "width" | "height", visual = false) => { setFit(next); setVisualFit(visual); onZoom?.(1 - zoom); }, [onZoom, zoom]);
  const changeFlow = useCallback(() => {
    // A link jump can precede the scroll event that updates readingPage.
    const current = containerRef.current === null ? readingPage : visiblePdfPage(containerRef.current) ?? readingPage;
    onPage(flow === "continuous" ? current : page);
    setFlow((value) => value === "paged" ? "continuous" : "paged");
  }, [flow, onPage, page, readingPage]);
  const changeAxis = useCallback(() => {
    const current = containerRef.current === null ? readingPage : visiblePdfPage(containerRef.current) ?? readingPage;
    onPage(flow === "continuous" ? current : page);
    setFlow("continuous"); setAxis((value) => value === "vertical" ? "horizontal" : "vertical");
  }, [flow, onPage, page, readingPage]);

  useEffect(() => {
    const host = containerRef.current;
    if (host === null || flow !== "continuous" || axis !== "horizontal") return;
    const onWheel = (event: WheelEvent) => {
      if (event.ctrlKey || event.deltaX !== 0 || event.deltaY === 0) return;
      event.preventDefault();
      host.scrollLeft += event.deltaY * (event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? host.clientWidth : 1);
    };
    host.addEventListener("wheel", onWheel, { passive: false });
    return () => host.removeEventListener("wheel", onWheel);
  }, [axis, flow]);

  useLayoutEffect(() => {
    // A prefix belongs to this reading context, never to a later page or pane.
    window.addEventListener("blur", clearPendingG);
    window.addEventListener("pointerdown", clearPendingG, true);
    window.addEventListener("focusin", clearPendingG, true);
    return () => {
      clearPendingG();
      window.removeEventListener("blur", clearPendingG);
      window.removeEventListener("pointerdown", clearPendingG, true);
      window.removeEventListener("focusin", clearPendingG, true);
    };
  }, [clearPendingG, keyboardEnabled, page, url, flow]);

  useLayoutEffect(() => {
    if (!keyboardEnabled) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Shift") return;
      if (event.defaultPrevented || handleNotesPaneKey(event)) { clearPendingG(); return; }
      if (event.target instanceof Element && event.target.closest(".notes-panel") !== null) { clearPendingG(); return; }
      const target = event.target;
      if (event.isComposing || event.metaKey || event.altKey || target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement
        || target instanceof HTMLSelectElement || target instanceof HTMLElement && target.isContentEditable) { clearPendingG(); return; }
      if (event.repeat && ["g", "H", "W", "w"].includes(event.key) && !event.ctrlKey && !sourceTools.cursorMode && !sourceTools.visualMode) {
        event.preventDefault(); event.stopImmediatePropagation(); return;
      }
      const prefixed = pendingG.current !== null;
      clearPendingG();
      if ((linkActive || event.key === "f" || event.ctrlKey && event.key === "o") && flushSync(() => linkKey(event))) {
        event.preventDefault(); event.stopImmediatePropagation(); return;
      }
      if (prefixed && !event.ctrlKey && ["H", "W", "g", "Escape"].includes(event.key)) {
        event.preventDefault(); event.stopImmediatePropagation();
        if (event.key === "H" || event.key === "W") changeFit(event.key === "H" ? "height" : "width", true);
        return;
      }
      const sourceHandled = event.key === "q" || event.key === "Escape" ? flushSync(() => sourceKey(event)) : sourceKey(event);
      if (sourceHandled) { event.preventDefault(); event.stopImmediatePropagation(); return; }
      if (!event.ctrlKey && event.key === "g") {
        event.preventDefault(); event.stopImmediatePropagation();
        readerRef.current?.setAttribute("data-key-prefix", "g");
        pendingG.current = window.setTimeout(() => { clearPendingG(); onGloss?.(); }, 420);
        return;
      }
      const host = containerRef.current;
      let action: (() => void) | undefined;
      if (!event.ctrlKey) {
        if (event.key === "W" || event.key === "w") action = () => changeFit("width");
        if (event.key === "H") action = () => changeFit("height");
        if (event.key === "P") action = changeFlow;
        if (event.key === "R") action = changeAxis;
      }
      if (host !== null) {
        const direction = ["k", "ArrowUp", "ArrowLeft", "PageUp", "u"].includes(event.key) ? -1 : 1;
        let distance = 0;
        if (!event.ctrlKey && ["j", "k", "ArrowDown", "ArrowUp"].includes(event.key)) distance = 100;
        if (["PageDown", "PageUp"].includes(event.key) || event.ctrlKey && ["d", "u"].includes(event.key)) distance = (axis === "vertical" ? host.clientHeight : host.clientWidth) * .5;
        if (distance !== 0) action = () => host.scrollBy(flow === "paged" || axis === "vertical" ? { top: direction * distance } : { left: direction * distance });
      }
      const turnPage = !event.ctrlKey && ["h", "l", "ArrowLeft", "ArrowRight"].includes(event.key)
        || flow === "paged" && !event.ctrlKey && ["PageUp", "PageDown"].includes(event.key)
        || flow === "paged" && event.ctrlKey && ["d", "u"].includes(event.key)
          && host !== null && (["PageUp", "u"].includes(event.key) ? host.scrollTop <= 1 : host.scrollTop + host.clientHeight >= host.scrollHeight - 1);
      if (turnPage) action = () => {
        const current = flow === "continuous" && host !== null ? visiblePdfPage(host) ?? page : page;
        const direction = ["h", "ArrowLeft", "PageUp", "u"].includes(event.key) ? -1 : 1;
        onPage(availablePages[Math.max(0, Math.min(availablePages.length - 1, availablePages.indexOf(current) + direction * step))] ?? page);
      };
      if (action !== undefined) { event.preventDefault(); event.stopImmediatePropagation(); action(); }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [availablePages, axis, changeAxis, changeFit, changeFlow, clearPendingG, flow, keyboardEnabled, linkActive, linkKey, onGloss, onPage, page, sourceKey, sourceTools.cursorMode, sourceTools.visualMode, step]);

  const handleTextLayer = useCallback(
    (pageNumber: number, viewport: PageViewport | null): void => {
      if (viewport === null) viewportsRef.current.delete(pageNumber);
      else viewportsRef.current.set(pageNumber, viewport);
    }, [],
  );

  const readSelection = useCallback((): void => {
    const root = readerRef.current;
    const selection = window.getSelection();
    if (root === null || selection === null || selection.rangeCount === 0 || selection.isCollapsed ||
      !root.contains(selection.anchorNode) || !root.contains(selection.focusNode)) {
      setSelectionState(null);
      setCopyLabel("Copy");
      return;
    }
    const text = selectionText(selection);
    if (text.length === 0) {
      setSelectionState(null);
      return;
    }

    const range = selection.getRangeAt(0);
    const layerElements = Array.from(root.querySelectorAll<HTMLElement>(".pdf-text-layer"));
    const surfaces = Array.from(root.querySelectorAll<HTMLElement>(".pdf-page-surface"));
    const pdfRects: PdfSelectionRect[] = [];
    const pageRects: SelectionState["pageRects"] = [];
    let menuRect: DOMRect | null = null;
    for (const clientRect of Array.from(range.getClientRects())) {
      if (clientRect.width <= 0 || clientRect.height <= 0) continue;
      for (const surface of surfaces) {
        const bounds = surface.getBoundingClientRect();
        const pageNumber = Number(surface.closest<HTMLElement>("[data-pdf-page]")?.dataset.pdfPage);
        if (bounds.width <= 0 || !Number.isInteger(pageNumber) || clientRect.right <= bounds.left || clientRect.left >= bounds.right
          || clientRect.bottom <= bounds.top || clientRect.top >= bounds.bottom) continue;
        const width = Number(surface.dataset.pdfWidth ?? 612) / bounds.width;
        const height = Number(surface.dataset.pdfHeight ?? 792) / bounds.height;
        pageRects.push({ page: pageNumber, rect: {
          x_min: (clientRect.left - bounds.left) * width, x_max: (clientRect.right - bounds.left) * width,
          y_min: (clientRect.top - bounds.top) * height, y_max: (clientRect.bottom - bounds.top) * height,
        } });
        break;
      }
      for (const layer of layerElements) {
        const layerRect = layer.getBoundingClientRect();
        const left = Math.max(clientRect.left, layerRect.left);
        const top = Math.max(clientRect.top, layerRect.top);
        const right = Math.min(clientRect.right, layerRect.right);
        const bottom = Math.min(clientRect.bottom, layerRect.bottom);
        if (left >= right || top >= bottom) continue;
        const pageNumber = Number(layer.dataset.page);
        const viewport = viewportsRef.current.get(pageNumber);
        if (viewport === undefined) continue;
        const first = viewport.convertToPdfPoint(
          left - layerRect.left,
          top - layerRect.top,
        ) as [number, number];
        const second = viewport.convertToPdfPoint(
          right - layerRect.left,
          bottom - layerRect.top,
        ) as [number, number];
        pdfRects.push({
          page: pageNumber,
          xMin: Math.min(first[0], second[0]),
          yMin: Math.min(first[1], second[1]),
          xMax: Math.max(first[0], second[0]),
          yMax: Math.max(first[1], second[1]),
        });
        menuRect = clientRect;
        break;
      }
    }
    if (pdfRects.length === 0 || menuRect === null) {
      setSelectionState(null);
      return;
    }
    const pages = [...new Set(pdfRects.map((rect) => rect.page))].sort((left, right) => left - right);
    const value: PdfTextSelection = {
      text,
      pages,
      start: selectionEndpoint(range.startContainer, range.startOffset),
      end: selectionEndpoint(range.endContainer, range.endOffset),
      rects: pdfRects,
    };
    setSelectionState({
      value,
      pageRects,
      menuLeft: Math.max(12, Math.min(window.innerWidth - 12, menuRect.left + menuRect.width / 2)),
      menuTop: Math.max(12, Math.min(window.innerHeight - 12, menuRect.bottom + 9)),
    });
    setCopyLabel("Copy");
  }, []);

  useEffect(() => {
    let frame = 0;
    const scheduleRead = (): void => {
      window.cancelAnimationFrame(frame);
      frame = window.requestAnimationFrame(readSelection);
    };
    window.document.addEventListener("selectionchange", scheduleRead);
    window.addEventListener("resize", scheduleRead);
    window.addEventListener("scroll", scheduleRead, true);
    return () => {
      window.cancelAnimationFrame(frame);
      window.document.removeEventListener("selectionchange", scheduleRead);
      window.removeEventListener("resize", scheduleRead);
      window.removeEventListener("scroll", scheduleRead, true);
    };
  }, [readSelection]);

  const copySelection = useCallback((): void => {
    if (selectionState === null) return;
    void navigator.clipboard.writeText(selectionState.value.text)
      .then(() => setCopyLabel("Copied"))
      .catch(() => setCopyLabel("Copy failed"));
  }, [selectionState]);

  const clearSelection = useCallback((): void => {
    window.getSelection()?.removeAllRanges();
    setSelectionState(null);
  }, []);

  useLayoutEffect(() => {
    const node = readerRef.current;
    if (node === null) return;
    const quit = (event: Event) => {
      if (flushSync(linkQuit)) { event.preventDefault(); return; }
      if (pendingG.current !== null) { clearPendingG(); event.preventDefault(); return; }
      const closed = flushSync(sourceQuit);
      if (closed) { event.preventDefault(); return; }
      if (selectionState !== null) { clearSelection(); event.preventDefault(); }
    };
    node.addEventListener("source-quit", quit);
    return () => node.removeEventListener("source-quit", quit);
  }, [clearPendingG, clearSelection, linkQuit, selectionState, sourceQuit]);

  const index = sourceTools.index;
  const selectedRange = selectionState === null || index === null ? null : wordsInRects(index, selectionState.pageRects);
  const selectedHighlights = selectedRange === null ? []
    : overlappingHighlights(highlights.filter((highlight) => highlight.origin === "user"), selectedRange);

  return (
    <section ref={readerRef} className="pdf-reader" tabIndex={-1} aria-label={`PDF: ${title}`} data-flow={flow} data-axis={axis} data-fit={fit}
      data-fit-bounds={visualFit ? "visual" : "page"}
      data-source-local-mode={linkHints.active || sourceTools.localMode || selectionState !== null ? "true" : undefined}
      data-link-hints={linkHints.active ? "true" : undefined}
      data-source-visual={keyboardEnabled && sourceTools.visualMode ? "true" : undefined}
      data-source-cursor={keyboardEnabled && sourceTools.cursorMode ? "true" : undefined}
      data-line-numbers={sourceTools.cursorMode ? sourceTools.lineNumberMode : undefined}
      onPointerUp={(event) => {
        let surface = event.target instanceof Element ? event.target.closest<HTMLElement>(".pdf-page-surface") : null;
        const selection = window.getSelection();
        const range = selection !== null && !selection.isCollapsed && selection.rangeCount > 0 ? selection.getRangeAt(0) : null;
        // A drag may end on another page; use the source page where the selection starts.
        if (range !== null) {
          const start = range.startContainer instanceof Element ? range.startContainer : range.startContainer.parentElement;
          const selectedSurface = start?.closest<HTMLElement>(".pdf-page-surface");
          if (selectedSurface != null && readerRef.current?.contains(selectedSurface)) surface = selectedSurface;
        }
        const frame = surface?.closest<HTMLElement>("[data-pdf-page]");
        if (surface === null || frame === null || frame === undefined) return;
        const pageNumber = Number(frame.dataset.pdfPage);
        const dimensions = sourceTools.index?.pages.find((item) => item.number === pageNumber);
        const bounds = surface.getBoundingClientRect();
        const selectedRect = range?.getClientRects()[0];
        const x = (selectedRect?.left ?? event.clientX) - bounds.left;
        const y = (selectedRect?.top ?? event.clientY) - bounds.top;
        sourceTools.pointerCursor(pageNumber, x / bounds.width * (dimensions?.width ?? Number(surface.dataset.pdfWidth ?? 612)),
          y / bounds.height * (dimensions?.height ?? Number(surface.dataset.pdfHeight ?? 792)));
      }}>
      <div className="pdf-toolbar" hidden={!toolbarVisible}>
        <div>
          <span className="eyebrow">Source document</span>
          <strong>{title}</strong>
        </div>
        <div className="pdf-controls">
          {flow === "paged" && <><button type="button" onClick={() => onPage(Math.max(firstPage, page - step))} disabled={page <= firstPage}>
            <span>Prev</span>
          </button>
          <span>
            {spread && lastVisiblePage !== page ? `${page}–${lastVisiblePage}` : page} / {pageCount}
          </span>
          <button
            type="button"
            onClick={() => onPage(Math.min(lastPage, page + step))}
            disabled={lastVisiblePage >= lastPage}
          >
            <span>Next</span>
          </button>
          <button type="button" className={spread ? "is-active" : ""} onClick={onToggleSpread}>
            {spread ? "Two pages" : "One page"}
          </button></>}
          {flow === "continuous" && <>
            <select aria-label="Source page" value={availablePages.includes(readingPage) ? readingPage : page} onChange={(event) => {
              const next = Number(event.target.value); setReadingPage(next); onPage(next);
            }}>
              {availablePages.map((value) => <option key={value} value={value}>Page {value} / {pageCount}</option>)}
            </select>
            <button type="button" aria-label="Zoom out source pages" disabled={zoom <= .6} onClick={() => onZoom?.(-.1)}>−</button>
            <button type="button" aria-label="Zoom in source pages" disabled={zoom >= 2} onClick={() => onZoom?.(.1)}>+</button>
          </>}
          <button type="button" aria-label="Fit width" title="Fit page width (W); fit content width (gW)" className={fit === "width" && !visualFit ? "is-active" : ""} onClick={() => changeFit("width")}>W</button>
          <button type="button" aria-label="Fit height" title="Fit page height (H); fit content height (gH)" className={fit === "height" && !visualFit ? "is-active" : ""} onClick={() => changeFit("height")}>H</button>
          <button type="button" aria-label="Toggle paged or continuous reading" title="Paged / continuous (P)" onClick={changeFlow}>{flow === "paged" ? "Paged" : "Continuous"}</button>
          <button type="button" aria-label="Toggle scroll direction" title="Rotate scrolling: vertical / horizontal (R)" onClick={changeAxis}>{axis === "vertical" ? "Vertical" : "Horizontal"}</button>
          <button type="button" className={darkInk ? "is-active" : ""} onClick={onToggleInk}>
            {darkInk ? "Dark" : "Light"}
          </button>
        </div>
      </div>
      <div className={`pdf-viewport ${step === 2 ? "is-spread" : ""}`} ref={containerRef} tabIndex={0} aria-label="PDF pages">
        {loading && <div className="reader-message"><span className="loader" /> Rendering source…</div>}
        {(error ?? loadError) !== null && <div className="reader-message error-message">{error ?? loadError}</div>}
        {pdfDocument !== null && visiblePages.map((visiblePage) => (
          <PdfPageCanvas
            key={visiblePage}
            document={pdfDocument}
            page={visiblePage}
            slotWidth={slotWidth - (sourceTools.cursorMode && sourceTools.lineNumberMode !== "off" ? 28 : 0)}
            slotHeight={containerHeight}
            fit={fit}
            visualFit={visualFit}
            zoom={zoom}
            darkInk={darkInk}
            pageCount={pageCount}
            onError={handleRenderError}
            onTextLayer={handleTextLayer}
            lazy={flow === "continuous"}
            sourceMarks={sourceTools.marks}
            sourceText={sourceTools.index?.text ?? ""}
            sourceDimensions={sourceTools.index?.pages.find((item) => item.number === visiblePage)}
          />
        ))}
      </div>
      {sourceTools.panel}
      {linkHints.panel}
      {selectionState !== null && (
        <div
          className="pdf-selection-menu"
          style={{ left: selectionState.menuLeft, top: selectionState.menuTop }}
          role="toolbar"
          aria-label="Selected PDF text"
          onMouseDown={(event) => event.preventDefault()}
        >
          <span title={selectionState.value.text}>
            {selectionState.value.text.length} chars · {selectionState.value.pages.length === 1
              ? `page ${selectionState.value.pages[0]}`
              : `pages ${selectionState.value.pages[0]}–${selectionState.value.pages.at(-1)}`}
          </span>
          <button type="button" onClick={copySelection}>{copyLabel}</button>
          <button
            type="button"
            className="is-primary"
            disabled={selectedRange === null}
            title={selectedRange === null ? "The selection holds no extracted words" : undefined}
            onClick={() => { if (selectedRange !== null) onToggleHighlight(selectedRange); clearSelection(); }}
          >
            {selectedHighlights.length > 0 ? "Remove highlight" : "Highlight"}
          </button>
          <button type="button" className="pdf-selection-close" onClick={clearSelection} aria-label="Clear selection">×</button>
        </div>
      )}
    </section>
  );
}
