import { useEffect, useRef } from "react";
import { helpGroups } from "../lib/keymap";

type HelpOverlayProps = { onClose: () => void };

const GROUPS = [
  {
    title: "Move",
    commands: [
      ["h j k l / arrows", "Move through papers, pages and sentences"],
      ["g g / G", "First / last page, or top / bottom of the view"],
      ["[ / ]", "Previous / next paper, or PDF page in Text"],
      ["Ctrl-d / Ctrl-u", "Half-screen down / up"],
      ["PageDown / PageUp", "Next / previous PDF page; scroll in other views"],
      ["Tab / Shift-Tab", "Next / previous view: Abstract, Overview, Glossary, Text, Graph"],
      ["Home / End", "First / last paper on the home page"],
      ["b · F1 / F10", "Find and open a paper"],
    ],
  },
  {
    title: "Read",
    commands: [
      ["↵ or o", "Open the selected paper, or the selected page in Overview"],
      ["p", "Toggle Overview / PDF"],
      ["m", "Toggle the PDF / its extracted plain text"],
      ["g", "Open the Glossary (pause after one g)"],
      ["L", "Graph of this paper: its citations, then its authors and venues (p, v)"],
      ["Y / M", "Add this paper to a reading list / the lists it is on"],
      ["H / U (Overview)", "Show / hide model and reader highlights"],
      ["O (Overview)", "Switch between logical units and the printed outline"],
      ["s (Overview)", "Read the logical unit at the selected page; [ / ] previous / next unit, Esc back"],
      ["F (Abstract, Overview, Glossary)", "Ask a model for the fields this paper lacks"],
      ["v · j/k · space (Overview)", "Mark mode: highlight a sentence, or remove the highlight it is in"],
      ["f · hint", "Follow a visible citation or PDF link"],
      ["Tab · Enter / Backspace / Esc", "Inspect a link hint · follow / edit hint / cancel"],
      ["Ctrl-o", "Return to the reading position before following a link"],
      ["d / 2", "Toggle one-page / two-page PDF view"],
      ["+ / −", "Zoom the PDF in / out"],
      ["W / H", "Fit PDF width / height (resets zoom)"],
      ["g W / g H", "Fit visible PDF content width / height with a small margin (resets zoom)"],
      ["P", "Toggle paged / continuous PDF reading"],
      ["R", "Rotate continuous scrolling: vertical / horizontal"],
      ["I", "Toggle dark ink / true colour for every rendered PDF page"],
    ],
  },
  {
    title: "PDF · Search & select",
    commands: [
      ["/ pattern ↵ · n / N", "Search the text and move through matches"],
      ["v · ap / ip", "Select around / inside a paragraph"],
      ["aw / iw · aW / iW · as / is", "Word, whitespace-delimited WORD, or sentence objects"],
      ["h / l · w / b · e / E", "Select by character, word start, or word end"],
      ["( / )", "Extend to the previous / next sentence start"],
      ["j / k", "Extend the selection"],
      ["o", "Swap the active end"],
      ["m", "Highlight the selection, or remove the highlights it overlaps"],
      ["y", "Copy the selection"],
    ],
  },
  {
    title: "PDF · Cursor mode",
    commands: [
      ["C", "Toggle the read-only block cursor"],
      ["L", "Line numbers: relative (default), absolute, off"],
      ["j / k · ↑ / ↓", "Next / previous printed line; counts work (3j)"],
      ["h / l · ← / →", "Previous / next character"],
      ["0 / $ · g g / G", "Line start / end; document start / end"],
      ["PageDown / PageUp · Ctrl-d / Ctrl-u", "Move the cursor half a screen down / up"],
      ["v", "Select from the cursor"],
      ["y y", "Copy this line"],
      ["y + motion · y ap", "Copy through a movement, or copy the paragraph"],
      ["Esc / q", "Cancel the pending action or selection, then leave Cursor mode"],
    ],
  },
  {
    title: "Notes · Vim",
    commands: [
      ["i / a / o · Esc", "Enter Insert mode / return to Normal without closing notes"],
      ["v / V / Ctrl-v", "Visual / line / block selection"],
      ["/ · ? · n / N", "Search forward / backward in the note; repeat / reverse"],
      ["ciw · dap · yy · p", "Change a word, delete a paragraph, yank and put"],
      ["u / U or Ctrl-r · .", "Undo / redo; repeat the last change"],
      ["q{register} … q · @{register}", "Record and replay a macro"],
      [":w / Ctrl-s", "Save the Markdown note"],
      [":source", "Reload the configured .vimrc without losing edits or undo"],
      [":q · :wq / :x / ZZ · :q! / ZQ", "Quit · save and quit · discard and quit"],
      [":%s/old/new/g", "Substitute throughout this note"],
      ["Ctrl-w h / l / w · :reader", "Focus reader / notes / other pane; return to reader"],
    ],
  },
  {
    title: "Application",
    commands: [
      [":", "Open the command menu"],
      [":abstract · :overview · :glossary · :text · :plain · :graph", "Switch the reader's view"],
      [":read · :reading · :unread", "Set the current work's reading status"],
      [":home · :history · :library · :spread · :ink · :help", "Go home or to the history, find a paper, toggle two pages or ink, show this list"],
      ["g l · :lists · :list <name>", "Reading lists; open one by name"],
      [":list-new <name> · :delete-list <exact name> · :order topological | year", "Create a list, delete one by its exact name, reorder the open list"],
      ["q / Esc", "Leave selection, close a panel, then go home"],
      ["T", "Show / pin reader controls (also reveal at the top edge)"],
      ["E", "Open / close Markdown notes"],
      ["?", "Show this reference"],
    ],
  },
] as const;

type HelpGroup = { title: string; commands: readonly (readonly [string, string])[] };

// The list surfaces render from the audited keymap table, after the application group.
const ALL_GROUPS: readonly HelpGroup[] = [...GROUPS, ...helpGroups()];

export function HelpOverlay({ onClose }: HelpOverlayProps) {
  const closeRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    closeRef.current?.focus();
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key === "Escape") {
        event.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onClose]);

  return (
    <div className="modal-backdrop" role="presentation" onMouseDown={onClose}>
      <section
        className="help-card"
        role="dialog"
        aria-modal="true"
        aria-labelledby="keymap-heading"
        onMouseDown={(event) => event.stopPropagation()}
      >
        <header>
          <div>
            <span className="eyebrow">No mouse required</span>
            <h2 id="keymap-heading">Key map</h2>
          </div>
          <button ref={closeRef} className="icon-button" type="button" onClick={onClose} aria-label="Close key map">
            ×
          </button>
        </header>
        <div className="key-groups">
          {ALL_GROUPS.map((group) => (
            <section key={group.title}>
              <h3>{group.title}</h3>
              {group.commands.map(([keys, action]) => (
                <div key={`${keys}|${action}`}>
                  <kbd>{keys}</kbd>
                  <span>{action}</span>
                </div>
              ))}
            </section>
          ))}
        </div>
        <p>
          The top bar moves from Abstract to Overview to Glossary to Text, increasing detail at
          each step; Graph places the paper among the works it cites and the works citing it.
        </p>
      </section>
    </div>
  );
}
