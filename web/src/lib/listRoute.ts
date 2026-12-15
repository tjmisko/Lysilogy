// Routes and colon commands of the reading-list pages. Pure, so Node tests can drive them.

import type { ListId } from "../types";
import { parseView, type ListViewId } from "./listViews.ts";

export type ListRoute = { kind: "lists" } | { kind: "list"; list: ListId; view: ListViewId };

/** The list route a hash names (`#lists`, `#list=3&view=2`); null for anything else. */
export function parseListRoute(hash: string): ListRoute | null {
  const bare = hash.replace(/^#/u, "");
  if (bare.split("&")[0] === "lists") return { kind: "lists" };
  const params = new URLSearchParams(bare);
  const raw = params.get("list");
  if (raw === null || !/^[1-9]\d{0,15}$/u.test(raw.trim())) return null;
  return { kind: "list", list: Number(raw.trim()), view: parseView(params.get("view")) };
}

export function listRouteHash(route: ListRoute): string {
  return route.kind === "lists" ? "#lists" : `#list=${route.list}&view=${route.view}`;
}

export type ReadingCommandStatus = "unread" | "reading" | "read";
export type OrderCommandStrategy = "topological" | "year";

export type AppCommand =
  | { kind: "lists" }
  | { kind: "list"; name: string }
  | { kind: "list-new"; name: string }
  | { kind: "delete-list"; name: string }
  | { kind: "read-status"; status: ReadingCommandStatus }
  | { kind: "order"; strategy: OrderCommandStrategy }
  | { kind: "error"; message: string };

/** Length in characters (code points), not UTF-16 units. */
const characters = (text: string): number => Array.from(text).length;

export const NAME_LIMIT = 120;

/**
 * A reading-list colon command, or null when `raw` names some other command. The argument keeps
 * its case: `:list RLHF basics` looks a name up, so it must not be lowercased. `:read`, `:reading`
 * and `:unread` are list commands only on a list page; the caller decides.
 */
export function parseListCommand(raw: string): AppCommand | null {
  const split = /^(\S+)(?:\s+(.*))?$/su.exec(raw.trim());
  if (split === null) return null;
  const name = (split[1] ?? "").toLowerCase();
  const argument = (split[2] ?? "").trim();
  const bare = (command: AppCommand): AppCommand =>
    argument === "" ? command : { kind: "error", message: `:${name} takes no argument.` };
  switch (name) {
    case "lists": return bare({ kind: "lists" });
    case "read":
    case "reading":
    case "unread": return bare({ kind: "read-status", status: name });
    case "list":
    case "list-new":
    case "delete-list": {
      if (argument === "") return { kind: "error", message: `Give a list name: :${name} <name>.` };
      if (name !== "list" && characters(argument) > NAME_LIMIT) {
        return { kind: "error", message: `A list name is at most ${NAME_LIMIT} characters.` };
      }
      return { kind: name, name: argument };
    }
    case "order": {
      const strategy = argument.toLowerCase();
      if (strategy !== "topological" && strategy !== "year") return { kind: "error", message: "Use :order topological or :order year." };
      return { kind: "order", strategy };
    }
    default: return null;
  }
}

/** The command names that take an argument; the command menu runs `name rest` as typed. */
export const ARGUMENT_COMMANDS: readonly string[] = ["list", "list-new", "delete-list", "order"];

/**
 * Resolve a name the way a command line would: an exact id, else an exact (case-insensitive)
 * name, else a unique case-insensitive prefix.
 */
export function resolveListName<T extends { id: number; name: string }>(
  lists: readonly T[],
  text: string,
): { kind: "found"; list: T } | { kind: "missing" } | { kind: "ambiguous"; matches: T[] } {
  const wanted = text.trim().toLowerCase();
  if (wanted === "") return { kind: "missing" };
  const byId = lists.find((list) => String(list.id) === text.trim());
  if (byId !== undefined) return { kind: "found", list: byId };
  const exact = lists.filter((list) => list.name.toLowerCase() === wanted);
  if (exact.length === 1 && exact[0] !== undefined) return { kind: "found", list: exact[0] };
  const prefixed = lists.filter((list) => list.name.toLowerCase().startsWith(wanted));
  if (prefixed.length === 1 && prefixed[0] !== undefined) return { kind: "found", list: prefixed[0] };
  return prefixed.length === 0 ? { kind: "missing" } : { kind: "ambiguous", matches: prefixed };
}

/**
 * The list `:delete-list` may delete: the one whose name is exactly `text`, with no id, prefix
 * or case folding, so a typo cannot delete the wrong list.
 */
export function exactListName<T extends { name: string }>(lists: readonly T[], text: string): { kind: "found"; list: T } | { kind: "missing" } | { kind: "ambiguous"; matches: T[] } {
  const matches = lists.filter((list) => list.name === text.trim());
  if (matches.length === 0) return { kind: "missing" };
  const [only] = matches;
  return matches.length === 1 && only !== undefined ? { kind: "found", list: only } : { kind: "ambiguous", matches };
}
