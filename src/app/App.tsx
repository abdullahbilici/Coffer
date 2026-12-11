import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { ChevronLeft, ChevronRight, Tag } from "lucide-react";
import type { TreeEdit } from "../components/sidebar/ProjectTree";
import { SettingsModal } from "../components/settings/SettingsModal";
import { Sidebar } from "../components/sidebar/Sidebar";
import { IconButton } from "../components/ui/IconButton";
import { Toast } from "../components/ui/Toast";
import { ChangesView } from "../components/views/ChangesView";
import { ContainerView } from "../components/views/ContainerView";
import { EmptySecretsView } from "../components/views/EmptySecretsView";
import { EmptyView } from "../components/views/EmptyView";
import { ItemEditor, emptyDraft } from "../components/views/ItemEditor";
import { ItemListView } from "../components/views/ItemListView";
import { ItemView } from "../components/views/ItemView";
import { LockScreen } from "../components/views/LockScreen";
import { PaymentEditor } from "../components/views/PaymentEditor";
import { PaymentsView } from "../components/views/PaymentsView";
import { SearchView } from "../components/views/SearchView";
import { TodoEditor } from "../components/views/TodoEditor";
import { TodosView } from "../components/views/TodosView";
import { AssistantView } from "../components/views/AssistantView";
import { useAppearance } from "../hooks/useAppearance";
import { useAssistant } from "../hooks/useAssistant";
import { useExpansion } from "../hooks/useExpansion";
import { useNavigation } from "../hooks/useNavigation";
import { useSession } from "../hooks/useSession";
import { useStoredState } from "../hooks/useStoredState";
import { useToast } from "../hooks/useToast";
import { useVault } from "../hooks/useVault";
import { api, errorMessage, type Tree } from "../lib/api";
import { linkTarget } from "../lib/links";
import { hasTag } from "../lib/tags";
import type { Copy, Run } from "./actions";
import { useVaultActions } from "./useVaultActions";
import styles from "./App.module.css";

/** Mirrors `links::OPEN_LINK`: a `coffer://` link is waiting (`api.takeLink`). */
const OPEN_LINK = "open-link";

/** Mirrors `capture::OPEN`: quick capture hands a conversation over to this window. */
const CAPTURE_OPEN = "capture-open";

/** Layout and routing; state and actions live in the hooks it composes. */
export function App() {
  const session = useSession();
  const { tree, reload } = useVault(session.entered);
  const toast = useToast();
  const nav = useNavigation(tree);
  const expansion = useExpansion(tree);
  const [treeEdit, setTreeEdit] = useState<TreeEdit | null>(null);
  const [appearance, setAppearance] = useAppearance();
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [changesSeen, setChangesSeen] = useStoredState("changes-seen", 0);
  /** Known before entering; an empty vault offers a restore on the launch screen. */
  const [vaultEmpty, setVaultEmpty] = useState(false);
  /** Settings → Assistant; off hides the assistant everywhere. */
  const [assistantOn, setAssistantOn] = useState(false);

  const { show: showToast } = toast;
  const showError = useCallback((error: unknown) => showToast(errorMessage(error)), [showToast]);
  const run: Run = useCallback(
    async (action) => {
      try {
        await action();
      } catch (error) {
        showError(error);
      }
    },
    [showError],
  );

  const copy: Copy = useCallback(
    async (text, secret = false) => {
      if (secret) await api.copySecret(text);
      else await navigator.clipboard.writeText(text);
      showToast("Copied to clipboard", "success");
    },
    [showToast],
  );

  const assistant = useAssistant(session, run, reload);
  const composerRef = useRef<HTMLTextAreaElement>(null);

  const { actions, saveItem, deleting } = useVaultActions({
    tree,
    reload,
    session,
    run,
    showError,
    nav,
    expansion,
    setTreeEdit,
  });

  // Ask for Touch ID once on launch (StrictMode runs effects twice in dev). An empty vault
  // waits on the launch screen instead, which offers a restore.
  const prompted = useRef(false);
  const { unlock } = session;
  useEffect(() => {
    if (prompted.current) return;
    prompted.current = true;
    void run(async () => {
      const empty = await api.vaultIsEmpty();
      setVaultEmpty(empty);
      if (!empty) await unlock();
    });
  }, [run, unlock]);

  const { entered } = session;
  useEffect(() => {
    if (!entered) return;
    void run(async () => setAssistantOn((await api.getSettings()).assistant.enabled));
  }, [entered, run]);

  const { select } = nav;
  const restored = useCallback(async () => {
    await reload();
    select(null);
    showToast("Vault restored", "success");
  }, [reload, select, showToast]);

  // Cmd+, opens Settings; Cmd+J opens the assistant with its field focused.
  const { selectAssistant } = actions;
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (!event.metaKey) return;
      if (event.code === "Comma" || event.key === ",") {
        event.preventDefault();
        setSettingsOpen(true);
      } else if (assistantOn && (event.code === "KeyJ" || event.key.toLowerCase() === "j")) {
        event.preventDefault();
        selectAssistant();
        requestAnimationFrame(() => composerRef.current?.focus());
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [selectAssistant, assistantOn]);

  // Registered once; reads the latest handlers through a ref.
  const openFromCapture = useRef<(id: number) => void>(() => {});
  openFromCapture.current = (id) => {
    setSettingsOpen(false);
    selectAssistant();
    void assistant.load();
    void assistant.open(id);
  };
  useEffect(() => {
    const unlisten = listen<number>(CAPTURE_OPEN, (e) => openFromCapture.current(e.payload));
    return () => void unlisten.then((stop) => stop());
  }, []);

  const imported = useCallback(async () => {
    await reload();
    showToast("Import applied", "success");
  }, [reload, showToast]);

  const merged = useCallback(async () => {
    await reload();
    showToast("Merge applied", "success");
  }, [reload, showToast]);

  // Registered once; reads the latest tree and handlers through a ref.
  const followLink = useRef<(url: string, known?: Tree) => void>(() => {});
  followLink.current = (url, known) => {
    const target = linkTarget(url);
    const vault = known ?? tree;
    if (!vault || !target) return;
    // Not here yet: another process (an MCP client) may have just written it. Look once.
    const missing = () => {
      if (known) return showToast("Nothing at that link");
      void run(async () => {
        await api.checkVault();
        await reload();
        followLink.current(url, await api.getTree());
      });
    };
    switch (target.kind) {
      case "item": {
        const item = vault.items.find((i) => i.id === target.id);
        if (!item) return missing();
        expansion.expandTo(item.projectId, item.folderId);
        const secret = target.secret ?? undefined;
        return nav.select({ kind: "item", id: item.id, ...(secret !== undefined && { secret }) });
      }
      case "project":
        if (!vault.projects.some((p) => p.id === target.id)) return missing();
        return actions.selectProject(target.id);
      case "folder":
        if (!vault.folders.some((f) => f.id === target.id)) return missing();
        return actions.selectFolder(target.id);
      case "todo": {
        const todo = vault.todos.find((t) => t.id === target.id);
        if (!todo) return missing();
        const note = vault.items.find((i) => i.id === todo.itemId);
        return note ? actions.openItem(note) : actions.selectTodos();
      }
    }
  };
  const treeReady = tree !== null;
  useEffect(() => {
    if (!entered || !treeReady) return;
    const take = () =>
      void api.takeLink().then(
        (url) => url && followLink.current(url),
        () => {},
      );
    take();
    const unlisten = listen(OPEN_LINK, take);
    return () => void unlisten.then((stop) => stop());
  }, [entered, treeReady]);

  const closeSettings = useCallback(() => setSettingsOpen(false), []);

  if (!session.entered) {
    return (
      <>
        <LockScreen
          onUnlock={() => run(session.unlock)}
          canRestore={vaultEmpty}
          run={run}
          onRestored={restored}
        />
        <Toast toast={toast.toast} onDismiss={toast.dismiss} />
      </>
    );
  }

  if (!tree) return null;

  const { selection, query } = nav;
  const shared = { tree, session, run, actions, onCopy: copy };

  const renderMain = () => {
    if (query.trim()) return <SearchView query={query} {...shared} />;

    switch (selection?.kind) {
      case "project":
        return (
          <ContainerView
            key={`project:${selection.id}`}
            projectId={selection.id}
            folderId={null}
            deleting={deleting}
            {...shared}
          />
        );
      case "folder": {
        const folder = tree.folders.find((f) => f.id === selection.id);
        return (
          folder && (
            <ContainerView
              key={`folder:${folder.id}`}
              projectId={folder.projectId}
              folderId={folder.id}
              deleting={deleting}
              {...shared}
            />
          )
        );
      }
      case "item":
        return (
          <ItemView
            key={`${selection.id}:${selection.secret}`}
            itemId={selection.id}
            highlight={selection.secret}
            onSave={saveItem}
            {...shared}
          />
        );
      case "newItem":
        return (
          <ItemEditor
            key={`${selection.projectId}:${selection.folderId}`}
            tree={tree}
            initial={emptyDraft(selection.projectId, selection.folderId)}
            heading="New item"
            onSave={saveItem}
            onCancel={() => nav.select({ kind: "project", id: selection.projectId })}
          />
        );
      case "tag":
        return (
          <ItemListView
            icon={Tag}
            title={selection.path}
            items={tree.items.filter((i) => hasTag(i, selection.path))}
            tree={tree}
            onOpen={actions.openItem}
            onSelectTag={actions.selectTag}
          />
        );
      case "todos":
        return <TodosView deleting={deleting} {...shared} />;
      case "todoEditor":
        return (
          <TodoEditor
            key={`${selection.id}:${selection.projectId}`}
            todoId={selection.id}
            projectId={selection.projectId}
            onCancel={nav.back}
            {...shared}
          />
        );
      case "payments":
        return <PaymentsView tree={tree} actions={actions} />;
      case "changes":
        return <ChangesView tree={tree} run={run} actions={actions} onSeen={setChangesSeen} />;
      case "trash":
        return <ChangesView tree={tree} run={run} actions={actions} trash />;
      case "empty":
        return <EmptySecretsView tree={tree} session={session} run={run} actions={actions} />;
      case "assistant":
        if (!assistantOn) return <EmptyView />;
        return (
          <AssistantView
            assistant={assistant}
            tree={tree}
            session={session}
            run={run}
            onCopy={copy}
            actions={actions}
            composerRef={composerRef}
          />
        );
      case "paymentEditor":
        return (
          <PaymentEditor
            key={`${selection.id}:${selection.projectId}`}
            paymentId={selection.id}
            projectId={selection.projectId}
            tree={tree}
            actions={actions}
            onCancel={nav.back}
          />
        );
      default:
        return <EmptyView />;
    }
  };

  return (
    <div className={styles.layout}>
      <Sidebar
        tree={tree}
        selection={selection}
        expanded={expansion.expanded}
        onToggle={expansion.toggle}
        onExpand={expansion.expand}
        onCollapseAll={expansion.collapseAll}
        deleting={deleting}
        query={query}
        onQueryChange={nav.setQuery}
        edit={treeEdit}
        onEdit={setTreeEdit}
        session={session}
        onLock={() => run(session.lock)}
        onSettings={() => setSettingsOpen(true)}
        assistant={assistantOn}
        changesSeen={changesSeen}
        actions={actions}
      />
      <main className={styles.main}>
        <nav className={styles.history} aria-label="History">
          <IconButton icon={ChevronLeft} label="Back" disabled={!nav.canBack} onClick={nav.back} />
          <IconButton
            icon={ChevronRight}
            label="Forward"
            disabled={!nav.canForward}
            onClick={nav.forward}
          />
        </nav>
        {renderMain()}
      </main>
      {settingsOpen && (
        <SettingsModal
          session={session}
          run={run}
          onCopy={copy}
          appearance={appearance}
          onAppearanceChange={setAppearance}
          onRestored={restored}
          onImported={imported}
          onMerged={merged}
          onAssistantChange={setAssistantOn}
          onClose={closeSettings}
        />
      )}
      <Toast toast={toast.toast} onDismiss={toast.dismiss} />
    </div>
  );
}
