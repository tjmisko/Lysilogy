import { useEffect, useMemo, useRef, useState } from "react";

import { ARGUMENT_COMMANDS } from "../lib/listRoute";

type CommandMenuProps = {
  onClose: () => void;
  onExecute: (command: string) => void;
};

const COMMANDS = [
  ["home", "Open the paper library home"],
  ["library", "Find a paper in the library"],
  ["switch", "Fuzzy-find another article"],
  ["abstract", "Open the paper's identity, abstract and citations"],
  ["overview", "Open the page grid"],
  ["glossary", "Open the technical glossary"],
  ["text", "Open the full paper text"],
  ["pdf", "Open the source PDF"],
  ["plain", "Open the extracted plain text"],
  ["graph", "Open the citation graph"],
  ["spread", "Toggle the two-page PDF spread"],
  ["ink", "Toggle dark ink / original colours"],
  ["help", "Open the complete key map"],
  ["history", "Open the reading history"],
  ["lists", "Open the reading lists"],
  ["list", "Open a list by name: list <name>"],
  ["list-new", "Create a list: list-new <name>"],
  ["delete-list", "Delete a list: delete-list <its exact name>"],
  ["order", "Reorder the open list: order topological | year"],
  ["read", "Mark the current paper read"],
  ["reading", "Mark the current paper reading"],
  ["unread", "Mark the current paper unread"],
] as const;

export function CommandMenu({ onClose, onExecute }: CommandMenuProps) {
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const matches = useMemo(() => {
    const needle = query.trim().toLocaleLowerCase();
    if (needle.length === 0) return [...COMMANDS];
    return COMMANDS.filter(([command, description]) =>
      `${command} ${description}`.toLocaleLowerCase().includes(needle),
    );
  }, [query]);
  const activeIndex = Math.min(active, Math.max(0, matches.length - 1));

  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  const execute = (): void => {
    const typed = query.trim();
    // A command with an argument runs as typed.
    if (/^\S+\s+\S/u.test(typed) && ARGUMENT_COMMANDS.includes(typed.split(/\s+/u)[0]?.toLowerCase() ?? "")) {
      onExecute(typed);
      return;
    }
    const exact = COMMANDS.find(([command]) => command === typed)?.[0];
    onExecute(exact ?? matches[activeIndex]?.[0] ?? typed);
  };

  return (
    <div className="command-menu-backdrop" role="presentation" onMouseDown={onClose}>
      <section
        className="command-menu"
        role="dialog"
        aria-modal="true"
        aria-label="Command menu"
        onMouseDown={(event) => event.stopPropagation()}
      >
        <label className="command-input">
          <span aria-hidden="true">:</span>
          <input
            ref={inputRef}
            value={query}
            aria-label="Command"
            autoComplete="off"
            spellCheck={false}
            placeholder="overview"
            onChange={(event) => {
              setQuery(event.target.value);
              setActive(0);
            }}
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                event.preventDefault();
                onClose();
              } else if (event.key === "ArrowDown" || (event.ctrlKey && event.key === "n")) {
                event.preventDefault();
                setActive((index) => Math.min(Math.max(0, matches.length - 1), index + 1));
              } else if (event.key === "ArrowUp" || (event.ctrlKey && event.key === "p")) {
                event.preventDefault();
                setActive((index) => Math.max(0, index - 1));
              } else if (event.key === "Tab") {
                const match = matches[activeIndex];
                if (match !== undefined) {
                  event.preventDefault();
                  setQuery(match[0]);
                }
              } else if (event.key === "Enter") {
                event.preventDefault();
                execute();
              }
            }}
          />
          <kbd>esc</kbd>
        </label>
        <div className="command-results" role="listbox" aria-label="Available commands">
          {matches.map(([command, description], index) => (
            <button
              key={command}
              type="button"
              role="option"
              aria-selected={index === activeIndex}
              className={index === activeIndex ? "is-active" : ""}
              onMouseEnter={() => setActive(index)}
              onClick={() => onExecute(command)}
            >
              <strong>:{command}</strong>
              <span>{description}</span>
            </button>
          ))}
          {matches.length === 0 && <p>No matching command. Press Enter to try it.</p>}
        </div>
      </section>
    </div>
  );
}
