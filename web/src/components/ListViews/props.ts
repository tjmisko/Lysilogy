import type { ListViewState } from "../../lib/listViewModel";
import type { ListModel } from "../../lib/listViews";
import type { ListActions } from "../../lib/useListDetail";

/**
 * What the list page hands every view. The page owns the cursor (`selectedId`, a node id, or
 * `group:<key>` for a topic header) and the keys that work on any node: j/k, 1-5, v, r, e, x,
 * u, a, A, O, T, E, X and the work panel. A view draws the projection and may bind keys of its
 * own while `keyboardEnabled` (h and l in the column views).
 */
export type ListViewProps = {
  model: ListModel;
  selectedId: string | null;
  onSelect: (cursorId: string) => void;
  onOpen: (cursorId: string) => void;
  actions: ListActions;
  keyboardEnabled: boolean;
  viewState: ListViewState;
  /** Tag colours by lowercase tag name; a topic whose label matches a tag wears its colour. */
  tagColors: Readonly<Record<string, string>>;
  /** The node whose note is being edited in place (`e`); only Sequence draws the input. */
  editingNoteId: string | null;
  onSaveNote: (nodeId: string, note: string) => void;
  onCancelNote: () => void;
};
