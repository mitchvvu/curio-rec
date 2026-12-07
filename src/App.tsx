import { useCallback, useEffect, useState } from "react";
import { Sidebar, type View } from "./components/Sidebar";
import { TitleBar } from "./components/TitleBar";
import { RecordView } from "./views/RecordView";
import { LibraryView } from "./views/LibraryView";
import { EditorView } from "./views/EditorView";
import { SettingsView } from "./views/SettingsView";
import {
  deleteRecording,
  getAppInfo,
  getRecording,
  listRecordings,
  revealInFolder,
  type AppInfo,
  type RecordingDetail,
  type RecordingSummary,
} from "./lib/api";
import { useI18n, type MessageKey } from "./i18n";

const subtitles: Record<View, MessageKey> = {
  record: "nav.record",
  library: "nav.library",
  editor: "nav.editor",
  settings: "nav.settings",
};

export default function App() {
  const { t } = useI18n();
  const [view, setView] = useState<View>("record");
  const [recordings, setRecordings] = useState<RecordingSummary[]>([]);
  const [libraryLoading, setLibraryLoading] = useState(true);
  const [active, setActive] = useState<RecordingDetail | null>(null);
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [recording, setRecording] = useState(false);

  const refreshLibrary = useCallback(async () => {
    setLibraryLoading(true);
    try {
      setRecordings(await listRecordings());
    } catch {
      setRecordings([]);
    } finally {
      setLibraryLoading(false);
    }
  }, []);

  useEffect(() => {
    void refreshLibrary();
    void getAppInfo().then(setInfo).catch(() => undefined);
  }, [refreshLibrary]);

  const openRecording = useCallback(async (id: string) => {
    try {
      const detail = await getRecording(id);
      setActive(detail);
      setView("editor");
    } catch (cause) {
      window.alert(cause instanceof Error ? cause.message : String(cause));
    }
  }, []);

  const handleRecorded = useCallback(
    (detail: RecordingDetail) => {
      setActive(detail);
      setRecording(false);
      void refreshLibrary();
      setView("editor");
    },
    [refreshLibrary],
  );

  const handleDelete = useCallback(
    async (id: string) => {
      if (!window.confirm(t("library.deleteConfirm"))) return;
      try {
        await deleteRecording(id);
        if (active?.meta.id === id) setActive(null);
        await refreshLibrary();
      } catch (cause) {
        window.alert(cause instanceof Error ? cause.message : String(cause));
      }
    },
    [active, refreshLibrary, t],
  );

  const currentView = view === "editor" && !active ? "library" : view;

  return (
    <div className="app">
      <TitleBar subtitle={t(subtitles[currentView])} />
      <div className="app-shell">
        <Sidebar
          view={currentView}
          onChange={setView}
          canEdit={Boolean(active)}
          recordings={recordings}
          activeId={active?.meta.id}
          onOpen={(id) => void openRecording(id)}
          info={info}
          recording={recording}
        />
        <main className="content">
          {currentView === "record" && (
            <RecordView
              onRecorded={handleRecorded}
              onRecordingChange={setRecording}
              debugBuild={Boolean(info?.debug)}
            />
          )}
          {currentView === "library" && (
            <LibraryView
              recordings={recordings}
              loading={libraryLoading}
              onOpen={(id) => void openRecording(id)}
              onDelete={(id) => void handleDelete(id)}
              onReveal={(path) => void revealInFolder(path)}
              onRecord={() => setView("record")}
            />
          )}
          {currentView === "editor" && active && (
            <EditorView
              detail={active}
              onUpdated={setActive}
              onBack={() => setView("library")}
              onReveal={(path) => void revealInFolder(path)}
            />
          )}
          {currentView === "settings" && (
            <SettingsView info={info} onReveal={(path) => void revealInFolder(path)} />
          )}
        </main>
      </div>
    </div>
  );
}
