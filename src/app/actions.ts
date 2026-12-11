import type { ItemSummary, PinRef, SavePaymentInput, SaveTodoInput, Todo } from "../lib/api";

/** Runs an async action and reports failures as a toast. */
export type Run = (action: () => Promise<unknown>) => Promise<void>;

/** Writes to the clipboard and confirms with a toast. A secret is copied by the backend
 * (kept out of clipboard history, cleared later). */
export type Copy = (text: string, secret?: boolean) => Promise<void>;

/** Mutations and navigation the sidebar and views can trigger. Implemented in `App`. */
export type VaultActions = {
  selectProject: (id: number) => void;
  selectFolder: (id: number) => void;
  selectTag: (path: string) => void;
  openItem: (item: ItemSummary) => void;
  /** Runs `then` once the unlock window is open, asking for Touch ID if needed. */
  guard: (then: () => void) => void;
  newItem: (projectId: number, folderId: number | null) => void;

  createProject: (name: string) => void;
  renameProject: (id: number, name: string) => void;
  deleteProject: (id: number) => void;

  /** Opens the inline name field for a new folder in the sidebar. */
  startCreateFolder: (projectId: number, parentId: number | null) => void;
  createFolder: (projectId: number, parentId: number | null, name: string) => void;
  renameFolder: (id: number, name: string) => void;
  deleteFolder: (id: number) => void;
  moveFolder: (id: number, projectId: number, parentId: number | null) => void;

  duplicateItem: (id: number) => void;
  /** Stores a note's new body as it is, e.g. with an empty secret filled in. */
  saveNoteBody: (item: ItemSummary, body: string) => Promise<void>;
  setPinned: (pin: PinRef, pinned: boolean) => void;
  /** Resolves once the tree has reloaded with the new order. */
  reorderPins: (order: PinRef[]) => Promise<void>;
  deleteItem: (id: number) => void;
  moveItem: (id: number, projectId: number, folderId: number | null) => void;

  selectTodos: () => void;
  /** Opens the todo editor; `id` null creates one, in `projectId` if given. */
  editTodo: (id: number | null, projectId: number | null) => void;
  /** Rejects on failure (after a toast) so the editor keeps the draft. */
  saveTodo: (input: SaveTodoInput) => Promise<void>;
  /** The row closes first: a toggled todo always leaves the list it was in. */
  setTodoDone: (id: number, done: boolean) => void;
  deleteTodo: (id: number) => void;
  /** Stores a todo's new description, e.g. with an empty secret filled in. */
  saveTodoDescription: (todo: Todo, description: string) => Promise<void>;

  selectPayments: () => void;
  selectChanges: () => void;
  selectTrash: () => void;
  selectEmpty: () => void;
  /** Stores a project's new overview, e.g. with an empty secret filled in. */
  saveOverview: (projectId: number, readme: string) => Promise<void>;
  /** Undoes an MCP change (restores what it deleted); resolves once the tree has reloaded. */
  undoChange: (id: number, force: boolean) => Promise<void>;
  /** Lets a change go for good: what it deleted leaves the Trash. */
  forgetChange: (id: number) => Promise<void>;
  emptyTrash: () => Promise<void>;
  clearChanges: () => Promise<void>;
  editPayment: (id: number | null, projectId: number | null) => void;
  /** Rejects on failure (after a toast) so the editor keeps the draft. */
  savePayment: (input: SavePaymentInput) => Promise<void>;
  deletePayment: (id: number) => void;

  selectAssistant: () => void;
};
