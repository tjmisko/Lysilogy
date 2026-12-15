import { useCallback, useEffect, useRef, useState } from "react";

import { ApiError, api } from "./api";
import { announceListsChanged } from "./listEvents";
import { listErrorMessage, orderAfterRestore } from "./listKeys";
import { listModel, nodeTitle } from "./listViews";
import type { ListDetail, ListEdge, ListEdgeKind, ListId, ListNode, NewListNode, ReadingStatus } from "../types";

export type ListMessage = { kind: "notice" | "error"; text: string };

/** A node as it was removed, with its edges, so `u` can put it back. */
export type RemovedNode = { node: ListNode; edges: ListEdge[] };

export type EdgeRef = { from: string; to: string; kind: ListEdgeKind };

/** What a list view can do to the list it shows. Every call resolves after the server answered. */
export type ListActions = {
  setStatus: (workId: string, status: ReadingStatus) => Promise<void>;
  setNote: (nodeId: string, note: string | null) => Promise<void>;
  /** Removes the node; `undo` brings it back. One level. True when it was removed. */
  remove: (nodeId: string) => Promise<boolean>;
  undo: () => Promise<boolean>;
  /** An exact permutation of every node id. */
  reorder: (nodeIds: string[]) => Promise<void>;
  orderBy: (strategy: "year" | "topological") => Promise<void>;
  addNode: (add: NewListNode) => Promise<ListNode | null>;
  addNodes: (adds: NewListNode[]) => Promise<number>;
  addEdge: (edge: EdgeRef) => Promise<boolean>;
  removeEdge: (edge: EdgeRef) => Promise<boolean>;
  reload: () => Promise<void>;
  notify: (text: string) => void;
  fail: (text: string) => void;
};

function describe(reason: unknown, detail: ListDetail | null): string {
  const titleOf = (id: string): string => {
    const node = detail === null ? undefined : listModel(detail).nodes.find((entry) => entry.id === id);
    return node === undefined ? id : nodeTitle(node);
  };
  if (reason instanceof ApiError) return listErrorMessage({ message: reason.message, code: reason.code }, titleOf);
  return reason instanceof Error ? reason.message : "The request failed.";
}

const toEdge = (edge: EdgeRef): ListEdge => ({ from: Number(edge.from), to: Number(edge.to), kind: edge.kind });

/** The request that adds `node` again; null for a work node whose work is gone. */
function addFor(node: ListNode): NewListNode | null {
  const note = node.note === null ? {} : { note: node.note };
  if (node.kind === "work") return node.work === null ? null : { kind: "work", work: node.work.id, ...note };
  return node.label === null ? null : { kind: node.kind, label: node.label, ...note };
}

/**
 * Put a removed node, its edges and its place in the order back. Returns the list as it then
 * stands. An edge the server now refuses (a cycle made since) is skipped.
 */
export async function restoreRemovedNode(list: ListId, removed: RemovedNode): Promise<ListDetail> {
  const add = addFor(removed.node);
  if (add === null) throw new Error("That item cannot be restored.");
  const restored = await api.addListNode(list, add);
  for (const edge of removed.edges) {
    const from = edge.from === removed.node.id ? restored.id : edge.from;
    const to = edge.to === removed.node.id ? restored.id : edge.to;
    try {
      await api.addListEdge(list, { from, to, kind: edge.kind });
    } catch {
      // The graph moved on; a link that no longer fits is left out.
    }
  }
  const detail = await api.list(list);
  const others = detail.nodes.filter((node) => node.id !== restored.id).map((node) => ({ id: String(node.id), position: node.ordinal }));
  const order = orderAfterRestore(others, removed.node.ordinal - 0.5, String(restored.id));
  return api.orderList(list, { nodes: order.map(Number) });
}

/**
 * One list and the operations on it. Mutations run one at a time, each replacing the local copy
 * with the server's answer.
 */
export function useListDetail(list: ListId) {
  const [detail, setDetail] = useState<ListDetail | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [message, setMessage] = useState<ListMessage | null>(null);
  const detailRef = useRef<ListDetail | null>(null);
  const chain = useRef<Promise<unknown>>(Promise.resolve());
  const removed = useRef<RemovedNode | null>(null);

  const apply = useCallback((next: ListDetail | null): void => {
    detailRef.current = next;
    setDetail(next);
  }, []);

  // The page is keyed by list, so a new list is a new hook; this loads the one it was given.
  useEffect(() => {
    const controller = new AbortController();
    api.list(list, controller.signal).then((next) => {
      apply(next);
      setLoaded(true);
    }).catch((reason: unknown) => {
      if (controller.signal.aborted) return;
      setLoaded(true);
      setMessage({ kind: "error", text: describe(reason, null) });
    });
    return () => controller.abort();
  }, [apply, list]);

  /** Run `work` after earlier mutations; failures become an error message and yield null. */
  const run = useCallback(<T,>(work: () => Promise<T>): Promise<T | null> => {
    const task = chain.current.then(async () => {
      try {
        return await work();
      } catch (reason: unknown) {
        setMessage({ kind: "error", text: describe(reason, detailRef.current) });
        return null;
      }
    });
    chain.current = task;
    return task;
  }, []);

  const refresh = useCallback(async (): Promise<void> => {
    apply(await api.list(list));
    announceListsChanged();
  }, [apply, list]);

  const reload = useCallback(async (): Promise<void> => {
    await run(async () => apply(await api.list(list)));
  }, [apply, list, run]);

  const actions: ListActions = {
    setStatus: async (workId, status) => {
      await run(async () => {
        await api.setReadingState(Number(workId), status);
        await refresh();
      });
    },
    setNote: async (nodeId, note) => {
      await run(async () => {
        await api.patchListNode(list, Number(nodeId), { note });
        await refresh();
      });
    },
    remove: async (nodeId) => (await run(async () => {
      const id = Number(nodeId);
      const node = detailRef.current?.nodes.find((entry) => entry.id === id);
      if (node === undefined) return false;
      const edges = detailRef.current?.edges.filter((edge) => edge.from === id || edge.to === id) ?? [];
      await api.removeListNode(list, id);
      removed.current = { node, edges };
      await refresh();
      return true;
    })) === true,
    undo: async () => {
      const result = await run(async () => {
        const pending = removed.current;
        if (pending === null) return false;
        apply(await restoreRemovedNode(list, pending));
        removed.current = null;
        announceListsChanged();
        return true;
      });
      return result === true;
    },
    reorder: async (nodeIds) => {
      await run(async () => apply(await api.orderList(list, { nodes: nodeIds.map(Number) })));
    },
    orderBy: async (strategy) => {
      await run(async () => apply(await api.orderList(list, { strategy })));
    },
    addNode: async (add) => run(async () => {
      const node = await api.addListNode(list, add);
      await refresh();
      return node;
    }),
    addNodes: async (adds) => {
      const added = await run(async () => {
        let count = 0;
        for (const add of adds) {
          try {
            await api.addListNode(list, add);
            count += 1;
          } catch (reason: unknown) {
            // A work already on the list is skipped; anything else stops the batch.
            if (!(reason instanceof ApiError && reason.code === "item_exists")) throw reason;
          }
        }
        await refresh();
        return count;
      });
      return added ?? 0;
    },
    addEdge: async (edge) => (await run(async () => {
      await api.addListEdge(list, toEdge(edge));
      await refresh();
      return true;
    })) === true,
    removeEdge: async (edge) => (await run(async () => {
      await api.removeListEdge(list, toEdge(edge));
      await refresh();
      return true;
    })) === true,
    reload,
    notify: (text) => setMessage({ kind: "notice", text }),
    fail: (text) => setMessage({ kind: "error", text }),
  };

  return { detail, loaded, message, clearMessage: () => setMessage(null), actions };
}
