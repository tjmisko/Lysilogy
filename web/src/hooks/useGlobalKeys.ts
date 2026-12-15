import { useEffect, useRef } from "react";
import { moveInPageGrid, type Direction } from "../lib/spatialNavigation";

type GlobalKeyOptions = {
  enabled: boolean;
  /** The Overview's active page. */
  activePage: number;
  pageCount: number;
  view: "abstract" | "overview" | "glossary" | "text" | "graph";
  textMode: "plain" | "pdf";
  onMovePage: (page: number) => void;
  onOpen: () => void;
  onGloss: () => void;
  onHelp: () => void;
  onLiterature: () => void;
  onSearch: () => void;
  onOpenPicker: () => void;
  onToggleView: () => void;
  onTogglePlain: () => void;
  onToggleSpread: () => void;
  onEscape: () => void;
  onPrevious: () => void;
  onNext: () => void;
  onPreviousPaper: () => void;
  onNextPaper: () => void;
  onInvert: () => void;
  onToggleModelHighlights: () => void;
  onToggleUserHighlights: () => void;
  onToggleMarkMode: () => void;
  onZoom: (delta: number) => void;
  onScroll: (delta: number) => void;
  onScrollTo: (edge: "start" | "end") => void;
  onPage: (direction: -1 | 1, distance: "half" | "full") => void;
};

function isEditable(target: EventTarget | null): boolean {
  return (
    target instanceof HTMLInputElement ||
    target instanceof HTMLTextAreaElement ||
    target instanceof HTMLSelectElement ||
    (target instanceof HTMLElement && target.isContentEditable)
  );
}

export function useGlobalKeys(options: GlobalKeyOptions): void {
  const optionsRef = useRef(options);
  const pendingG = useRef<number | null>(null);

  useEffect(() => {
    optionsRef.current = options;
  }, [options]);

  useEffect(() => {
    const clearPendingG = (): void => {
      if (pendingG.current !== null) {
        window.clearTimeout(pendingG.current);
        pendingG.current = null;
      }
    };

    const onKeyDown = (event: KeyboardEvent): void => {
      const current = optionsRef.current;
      if (!current.enabled || event.defaultPrevented) return;
      if (event.key === "Escape") {
        clearPendingG();
        current.onEscape();
        return;
      }
      if (isEditable(event.target) || event.metaKey || event.altKey) return;
      if (event.ctrlKey) {
        if (event.key === "ArrowDown") {
          event.preventDefault();
          current.onNextPaper();
        } else if (event.key === "ArrowUp") {
          event.preventDefault();
          current.onPreviousPaper();
        } else if (event.key === "d" || event.key === "u") {
          event.preventDefault();
          current.onPage(event.key === "d" ? 1 : -1, "half");
        }
        return;
      }

      const move = (direction: Direction) => {
        const next = moveInPageGrid(current.activePage, direction);
        if (next !== null) current.onMovePage(next);
      };
      switch (event.key) {
        case "h":
        case "ArrowLeft":
          if (current.view === "overview") {
            event.preventDefault();
            move("left");
          } else if (current.view === "text" && current.textMode === "pdf") {
            event.preventDefault();
            current.onPrevious();
          }
          break;
        case "l":
        case "ArrowRight":
          if (current.view === "overview") {
            event.preventDefault();
            move("right");
          } else if (current.view === "text" && current.textMode === "pdf") {
            event.preventDefault();
            current.onNext();
          }
          break;
        case "j":
        case "ArrowDown":
          event.preventDefault();
          if (current.view === "text" || current.view === "abstract") current.onScroll(120);
          else if (current.view === "overview") move("down");
          break;
        case "k":
        case "ArrowUp":
          event.preventDefault();
          if (current.view === "text" || current.view === "abstract") current.onScroll(-120);
          else if (current.view === "overview") move("up");
          break;
        case "G":
          event.preventDefault();
          clearPendingG();
          if (
            current.view === "abstract"
            || (current.view === "text" && current.textMode === "plain")
          ) current.onScrollTo("end");
          else if (current.view === "overview") current.onMovePage(Math.max(1, current.pageCount));
          break;
        case "g":
          event.preventDefault();
          if (pendingG.current !== null) {
            clearPendingG();
            if (
              current.view === "abstract"
              || (current.view === "text" && current.textMode === "plain")
            ) current.onScrollTo("start");
            else if (current.view === "overview") current.onMovePage(1);
          } else {
            pendingG.current = window.setTimeout(() => {
              pendingG.current = null;
              optionsRef.current.onGloss();
            }, 420);
          }
          break;
        case "Enter":
        case "o":
          if (current.view === "overview") {
            event.preventDefault();
            current.onOpen();
          }
          break;
        case "d":
          if (current.view === "text" && current.textMode === "pdf") {
            event.preventDefault();
            current.onToggleSpread();
          }
          break;
        case "?":
          event.preventDefault();
          current.onHelp();
          break;
        case "L":
          // PDF Cursor mode consumes its own L (line numbers) in a capture
          // listener and stops propagation, so this only runs outside it.
          event.preventDefault();
          current.onLiterature();
          break;
        case "/":
          event.preventDefault();
          current.onSearch();
          break;
        case "b":
          event.preventDefault();
          current.onOpenPicker();
          break;
        case "p":
          event.preventDefault();
          current.onToggleView();
          break;
        case "m":
          event.preventDefault();
          current.onTogglePlain();
          break;
        case "2":
          if (current.view === "text" && current.textMode === "pdf") {
            event.preventDefault();
            current.onToggleSpread();
          }
          break;
        case "[":
          event.preventDefault();
          current.onPrevious();
          break;
        case "]":
          event.preventDefault();
          current.onNext();
          break;
        case "I":
          event.preventDefault();
          current.onInvert();
          break;
        case "H":
          if (current.view === "overview") {
            event.preventDefault();
            current.onToggleModelHighlights();
          }
          break;
        case "U":
          if (current.view === "overview") {
            event.preventDefault();
            current.onToggleUserHighlights();
          }
          break;
        case "v":
          if (current.view === "overview") {
            event.preventDefault();
            current.onToggleMarkMode();
          }
          break;
        case "=":
        case "+":
          if (current.view === "text" && current.textMode === "pdf") {
            event.preventDefault();
            current.onZoom(0.1);
          }
          break;
        case "-":
          if (current.view === "text" && current.textMode === "pdf") {
            event.preventDefault();
            current.onZoom(-0.1);
          }
          break;
        case "PageDown":
          event.preventDefault();
          current.onPage(1, "full");
          break;
        case "PageUp":
          event.preventDefault();
          current.onPage(-1, "full");
          break;
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => {
      clearPendingG();
      window.removeEventListener("keydown", onKeyDown);
    };
  }, []);
}
