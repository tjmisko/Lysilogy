// The declared keymap of the history page and the graph overlay, and the keys they must not
// collide with. HelpOverlay renders from it and web/scripts/keymap.test.mjs audits it, so a new
// binding is one row here and the audit says where it clashes.

/** A key as `KeyboardEvent.key` names it, with `Ctrl-` for the control modifier. Sequences are space separated ("g r"). */
export type KeyChord = string;

export type KeyBinding = {
  /** Alternatives that do the same thing. */
  keys: readonly KeyChord[];
  action: string;
  /** Sub-states of the context in which the binding is live; every state when absent. */
  scopes?: readonly string[];
  /** The one app-wide binding of this key, repeated by a page that spells it out; it never collides with the global table. */
  global?: true;
};

export type KeyContext = {
  id: string;
  title: string;
  /** Shown in the key map; contexts that only exist for the audit stay out of it. */
  help: boolean;
  bindings: readonly KeyBinding[];
};

const GLOBAL: KeyContext = {
  id: "global",
  title: "Everywhere",
  help: false,
  bindings: [
    { keys: ["g r"], action: "Reading history" },
    { keys: ["g l"], action: "Reading lists" },
  ],
};

const HISTORY: KeyContext = {
  id: "history",
  title: "History",
  help: true,
  bindings: [
    { keys: ["j", "ArrowDown"], action: "Next row (more days load at the end)" },
    { keys: ["k", "ArrowUp"], action: "Previous row" },
    { keys: ["g g"], action: "First row" },
    { keys: ["G"], action: "Last row" },
    { keys: ["Ctrl-d", "Ctrl-u"], action: "Half-screen down / up" },
    { keys: ["[", "]"], action: "Previous / next day" },
    { keys: ["Enter", "o"], action: "Reopen at the reading position" },
    { keys: ["/"], action: "Filter by text" },
    { keys: ["1", "2", "3", "4", "5"], action: "Filter kinds: papers, sections, searches, graph, lists" },
    { keys: ["z o", "z c", "z a", "z R", "z M"], action: "Expand / collapse a session; all open / all closed" },
    { keys: ["I"], action: "Works inspected in the graph" },
    { keys: ["Escape"], action: "Leave inspected, clear the filter, clear kinds" },
  ],
};

const GRAPH: KeyContext = {
  id: "graph",
  title: "Graph: citations, people, venues",
  help: true,
  bindings: [
    { keys: ["j", "l", "ArrowDown", "ArrowRight"], action: "Next work by year; next row in a person's or venue's list" },
    { keys: ["k", "h", "ArrowUp", "ArrowLeft"], action: "Previous work by year; previous row" },
    { keys: ["G"], action: "Newest work; last row" },
    { keys: ["0"], action: "Back to the centre paper; first row" },
    { keys: ["Enter", "o"], action: "Open the work if it is in the library, else centre the graph on it; open a person or venue" },
    { keys: ["."], action: "Centre the citation graph on the selected work" },
    { keys: ["p", "P"], action: "The selected work's first or last listed author" },
    { keys: ["v"], action: "The selected work's venue" },
    { keys: ["u", "Backspace"], action: "Back to the previous view" },
    { keys: ["m"], action: "Mark the selected work: pinned, downplayed, hidden, none" },
    { keys: ["t"], action: "Tag the selected work" },
    { keys: ["H"], action: "Show or leave out hidden works" },
    { keys: ["Y"], action: "Add the selected work to a reading list" },
    { keys: ["a", "r", "c"], action: "Show all works, references only, or citing works only", scopes: ["citations"] },
    { keys: ["1", "2"], action: "One or two citation hops", scopes: ["citations"] },
    { keys: ["[", "]"], action: "Previous or next list: works, co-authors, venues (person); works, library, authors (venue)", scopes: ["person", "venue"] },
    { keys: ["s"], action: "Co-authors over all years, the last ten, five or two", scopes: ["person"] },
  ],
};

const LISTS: KeyContext = {
  id: "lists",
  title: "Reading lists",
  help: true,
  bindings: [
    { keys: ["j", "k", "ArrowDown", "ArrowUp"], action: "Next / previous list or row" },
    { keys: ["Ctrl-d", "Ctrl-u"], action: "Ten rows down / up" },
    { keys: ["g g", "G"], action: "First / last" },
    { keys: ["Enter", "o"], action: "Open the list; open the paper, or its details when it is not in the library" },
    { keys: ["/"], action: "Filter" },
    { keys: ["q", "Escape"], action: "Clear the filter, else back" },
    { keys: ["n"], action: "New list", scopes: ["index"] },
    { keys: ["R"], action: "Rename the list", scopes: ["index"] },
    { keys: ["A"], action: "Archive or restore the list", scopes: ["index"] },
    { keys: ["z a"], action: "Show archived lists", scopes: ["index"] },
    { keys: ["1", "2", "3", "4", "5"], action: "Views: sequence, topics, timeline, graph, next up", scopes: ["list"] },
    { keys: ["v", "L"], action: "Next view; the graph view", scopes: ["list"] },
    { keys: ["h", "l", "ArrowLeft", "ArrowRight"], action: "Previous / next column (topics, timeline, graph)", scopes: ["list"] },
    { keys: ["a", "A"], action: "Add a paper, topic or claim by name; add from a paper's references or citing works", scopes: ["list"] },
    { keys: ["x", "u"], action: "Remove the row; undo the removal", scopes: ["list"] },
    { keys: ["r"], action: "Reading status: unread, reading, read", scopes: ["list"] },
    { keys: ["e"], action: "Edit the row's note", scopes: ["list"] },
    { keys: ["J", "K"], action: "Move the row down / up", scopes: ["list"] },
    { keys: ["d d", "p", "P"], action: "Cut the row; put it below / above", scopes: ["list"] },
    { keys: ["s", "S"], action: "Next sort; reverse it (view only)", scopes: ["list"] },
    { keys: ["O", "T"], action: "New topic; file the paper under topics", scopes: ["list"] },
    { keys: ["E", "X"], action: "Draw a prerequisite edge to the next row chosen; remove an edge", scopes: ["list"] },
    { keys: ["z o", "z c", "z R", "z M", "z g"], action: "Open / close a topic group, all open / all closed; group by topic", scopes: ["list"] },
  ],
};

// Reader and home keys that sit under the global table. Not exhaustive: the keys the global table could shadow.
// The glossary's bare g (opened after a pause) is left out: it is a prefix of every g sequence by design.
const READER: KeyContext = {
  id: "reader",
  title: "Reader and home",
  help: false,
  bindings: [
    { keys: ["h", "j", "k", "l", "ArrowLeft", "ArrowDown", "ArrowUp", "ArrowRight"], action: "Move" },
    { keys: ["g g"], action: "First page" },
    { keys: ["G"], action: "Last page" },
    { keys: ["g W", "g H"], action: "Fit visible PDF content" },
    { keys: ["[", "]"], action: "Previous / next paper or page" },
    { keys: ["/"], action: "Search" },
    { keys: ["b"], action: "Library" },
    { keys: ["L"], action: "Citation graph" },
    { keys: ["Enter", "o"], action: "Open" },
    { keys: ["m", "p", "f", "2", "W", "H", "P", "R", "I", "C", "U", "+", "-"], action: "Reader controls" },
    { keys: ["T", "E", "?", ":"], action: "Application panels" },
    { keys: ["Y", "M"], action: "Add the paper to a reading list; the lists it is on" },
    { keys: ["O", "s", "F"], action: "Overview outline, read the unit at the page, request model fields" },
    { keys: ["q", "Escape"], action: "Back" },
  ],
};

export const KEYMAP: readonly KeyContext[] = [GLOBAL, HISTORY, GRAPH, LISTS, READER];

/** Collisions that are deliberate; none are declared now. */
export const KEYMAP_WAIVERS: readonly { context: string; keys: KeyChord; against: KeyChord; reason: string }[] = [];

/** Contexts the key map shows, as `[keys, action]` rows with alternatives joined by " / ". */
export function helpGroups(): { title: string; commands: [string, string][] }[] {
  return KEYMAP.filter((context) => context.help).map((context) => ({
    title: context.title,
    commands: context.bindings.map((binding): [string, string] => [binding.keys.join(" / "), binding.action]),
  }));
}

export type KeyCollision = { context: string; keys: KeyChord; against: KeyChord; other: string };

const tokens = (chord: KeyChord): string[] => chord.split(" ");

/** The same chord, or one that is a strict prefix of the other (so the shorter fires before the longer completes). */
function clash(left: KeyChord, right: KeyChord): boolean {
  const a = tokens(left);
  const b = tokens(right);
  const shared = Math.min(a.length, b.length);
  return a.slice(0, shared).every((token, index) => token === b[index]);
}

const scopesOverlap = (left: KeyBinding, right: KeyBinding): boolean =>
  left.scopes === undefined || right.scopes === undefined || left.scopes.some((scope) => right.scopes?.includes(scope));

/**
 * Every pair of bindings that cannot both fire: within one context when their scopes overlap, and
 * between the global table and every other context. Waived pairs are left out.
 */
export function findCollisions(
  contexts: readonly KeyContext[] = KEYMAP,
  waivers: typeof KEYMAP_WAIVERS = KEYMAP_WAIVERS,
): KeyCollision[] {
  const found: KeyCollision[] = [];
  const waived = (context: string, keys: KeyChord, against: KeyChord): boolean =>
    waivers.some((waiver) => waiver.context === context && waiver.keys === keys && waiver.against === against);
  const compare = (context: string, left: KeyBinding, other: string, right: KeyBinding): void => {
    for (const keys of left.keys) {
      for (const against of right.keys) {
        if (!clash(keys, against) || waived(context, keys, against)) continue;
        found.push({ context, keys, against, other });
      }
    }
  };
  for (const context of contexts) {
    context.bindings.forEach((left, at) => {
      context.bindings.slice(at + 1).forEach((right) => {
        if (scopesOverlap(left, right)) compare(context.id, left, context.id, right);
      });
    });
    if (context.id === "global") continue;
    const global = contexts.find((entry) => entry.id === "global");
    for (const left of context.bindings) {
      if (left.global === true) continue;
      for (const right of global?.bindings ?? []) compare(context.id, left, "global", right);
    }
  }
  return found;
}
