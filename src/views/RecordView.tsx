import { useEffect, useMemo, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  assetUrl,
  DEFAULT_AUTO_ZOOM,
  DEFAULT_CURSOR_OVERLAY,
  isDesktop,
  listCameras,
  listMicrophones,
  listSources,
  recordingStatus,
  startRecording,
  stopRecording,
  type CaptureSource,
  type RecorderStatus,
  type RecordingDetail,
} from "../lib/api";
import {
  acquireDisplayStream,
  startWebRecording,
  type WebRecordingSession,
} from "../lib/webCapture";
import { formatTimer } from "../lib/format";
import { useI18n } from "../i18n";
import { Icon } from "../components/Icons";

const idleStatus: RecorderStatus = {
  recording: false,
  elapsedMs: 0,
  frameCount: 0,
  cursorSamples: 0,
  previewPath: null,
  error: null,
};

const DELAYS = [0, 3, 5, 10] as const;

function windowAction(action: "minimize" | "close") {
  if (!isDesktop) return;
  const win = getCurrentWindow();
  if (action === "minimize") void win.minimize();
  else void win.close();
}

export function RecordView({
  onRecorded,
  onRecordingChange,
  debugBuild,
}: {
  onRecorded: (detail: RecordingDetail) => void;
  onRecordingChange: (recording: boolean) => void;
  debugBuild: boolean;
}) {
  const { t } = useI18n();
  const [sources, setSources] = useState<CaptureSource[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [tab, setTab] = useState<"monitor" | "window">("monitor");
  const [fps, setFps] = useState(30);
  const [captureCursor, setCaptureCursor] = useState(true);
  const [autoZoom, setAutoZoom] = useState(true);
  const [targetZoom, setTargetZoom] = useState(1.6);
  const [cursorOverlay, setCursorOverlay] = useState(true);
  const [cameras, setCameras] = useState<string[]>([]);
  const [cameraEnabled, setCameraEnabled] = useState(false);
  const [cameraDevice, setCameraDevice] = useState("");
  const [cameraLoading, setCameraLoading] = useState(true);
  const [microphones, setMicrophones] = useState<string[]>([]);
  const [micEnabled, setMicEnabled] = useState(false);
  const [micDevice, setMicDevice] = useState("");
  const [micLoading, setMicLoading] = useState(true);
  const [delay, setDelay] = useState<number>(0);
  const [delayMenu, setDelayMenu] = useState(false);
  const [optionsOpen, setOptionsOpen] = useState(false);
  const [countdownLeft, setCountdownLeft] = useState<number | null>(null);
  const [status, setStatus] = useState<RecorderStatus>(idleStatus);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [liveStream, setLiveStream] = useState<MediaStream | null>(null);
  const previewRef = useRef<HTMLVideoElement>(null);
  const pendingStreamRef = useRef<MediaStream | null>(null);
  const sessionRef = useRef<WebRecordingSession | null>(null);
  const finishingRef = useRef(false);

  const load = async () => {
    setLoading(true);
    setLoadError(null);
    try {
      const list = await listSources(true, true);
      setSources(list);
      setSelectedId((current) => current ?? list.find((source) => source.isPrimary)?.id ?? list[0]?.id ?? null);
    } catch (cause) {
      setLoadError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void listCameras()
      .then((list) => {
        setCameras(list);
        setCameraDevice((current) => current || list[0] || "");
      })
      .catch(() => setCameras([]))
      .finally(() => setCameraLoading(false));
    void listMicrophones()
      .then((list) => {
        setMicrophones(list);
        setMicDevice((current) => current || list[0] || "");
      })
      .catch(() => setMicrophones([]))
      .finally(() => setMicLoading(false));
  }, []);

  useEffect(() => {
    void load();
    void recordingStatus()
      .then((next) => {
        if (next.recording) {
          setStatus(next);
          onRecordingChange(true);
        }
      })
      .catch(() => undefined);
  }, []);

  useEffect(() => {
    if (!status.recording) return;
    let cancelled = false;
    const timer = window.setInterval(() => {
      void recordingStatus()
        .then((next) => {
          if (!cancelled) setStatus(next);
        })
        .catch(() => undefined);
    }, 400);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [status.recording]);

  useEffect(() => {
    const video = previewRef.current;
    if (video && liveStream) {
      video.srcObject = liveStream;
      void video.play().catch(() => undefined);
    }
    return () => {
      if (video) video.srcObject = null;
    };
  }, [liveStream, status.recording]);

  useEffect(() => {
    return () => {
      pendingStreamRef.current?.getTracks().forEach((track) => track.stop());
      pendingStreamRef.current = null;
      void sessionRef.current?.abort();
      sessionRef.current = null;
    };
  }, []);

  const filtered = useMemo(() => sources.filter((source) => source.kind === tab), [sources, tab]);
  const selected = sources.find((source) => source.id === selectedId) ?? null;
  const preview = assetUrl(status.previewPath);

  const changeTab = (next: "monitor" | "window") => {
    setTab(next);
    const first = sources.find((source) => source.kind === next);
    setSelectedId(first?.id ?? null);
  };

  const startNow = async (streamArg?: MediaStream) => {
    if (!selected) {
      setError(t("record.chooseSource"));
      return;
    }
    if (cameraEnabled && !cameraDevice) {
      setError(t("record.cameraMissing"));
      return;
    }
    if (micEnabled && !micDevice) {
      setError(t("record.micMissing"));
      return;
    }
    setBusy(true);
    setError(null);
    setOptionsOpen(false);
    setDelayMenu(false);

    if (!isDesktop) {
      try {
        const next = await startRecording({
          sourceId: selected.id,
          fps,
          captureCursor,
          autoZoom: { ...DEFAULT_AUTO_ZOOM, enabled: autoZoom, targetZoom },
          cursorOverlay: { ...DEFAULT_CURSOR_OVERLAY, enabled: cursorOverlay },
          camera: cameraEnabled ? cameraDevice : null,
          microphone: micEnabled ? micDevice : null,
        });
        setStatus(next);
        onRecordingChange(true);
      } catch (cause) {
        setError(cause instanceof Error ? cause.message : String(cause));
      } finally {
        setBusy(false);
      }
      return;
    }

    let stream = streamArg ?? pendingStreamRef.current;
    pendingStreamRef.current = null;
    try {
      if (!stream) stream = await acquireDisplayStream(fps);
      const session = await startWebRecording(stream, {
        source: selected,
        fps,
        captureCursor,
        autoZoom: { ...DEFAULT_AUTO_ZOOM, enabled: autoZoom, targetZoom },
        cursorOverlay: { ...DEFAULT_CURSOR_OVERLAY, enabled: cursorOverlay },
        camera: cameraEnabled ? cameraDevice : null,
        microphone: micEnabled ? micDevice : null,
      });
      sessionRef.current = session;
      setLiveStream(stream);
      setStatus(session.startStatus);
      onRecordingChange(true);
      session.onEnded(() => {
        if (sessionRef.current === session) void finish();
      });
    } catch (cause) {
      stream?.getTracks().forEach((track) => track.stop());
      setLiveStream(null);
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  };

  const begin = async () => {
    if (!selected) {
      setError(t("record.chooseSource"));
      return;
    }
    if (cameraEnabled && !cameraDevice) {
      setError(t("record.cameraMissing"));
      return;
    }
    if (micEnabled && !micDevice) {
      setError(t("record.micMissing"));
      return;
    }
    setError(null);
    setDelayMenu(false);
    setOptionsOpen(false);

    if (!isDesktop) {
      if (delay > 0) setCountdownLeft(delay);
      else await startNow();
      return;
    }

    // getDisplayMedia needs a user gesture, so acquire the stream before a delayed countdown.
    setBusy(true);
    try {
      const stream = await acquireDisplayStream(fps);
      pendingStreamRef.current = stream;
      setLiveStream(stream);
      if (delay > 0) setCountdownLeft(delay);
      else await startNow(stream);
    } catch (cause) {
      pendingStreamRef.current?.getTracks().forEach((track) => track.stop());
      pendingStreamRef.current = null;
      setLiveStream(null);
      setBusy(false);
      setError(cause instanceof Error ? cause.message : String(cause));
    }
  };

  useEffect(() => {
    if (countdownLeft === null) return;
    if (countdownLeft <= 0) {
      setCountdownLeft(null);
      const stream = pendingStreamRef.current;
      pendingStreamRef.current = null;
      void startNow(stream ?? undefined);
      return;
    }
    const timer = window.setTimeout(() => setCountdownLeft(countdownLeft - 1), 1000);
    return () => window.clearTimeout(timer);
  }, [countdownLeft]);

  const cancelCountdown = () => {
    setCountdownLeft(null);
    pendingStreamRef.current?.getTracks().forEach((track) => track.stop());
    pendingStreamRef.current = null;
    setLiveStream(null);
    setBusy(false);
  };

  async function finish() {
    if (finishingRef.current) return;
    const session = sessionRef.current;
    finishingRef.current = true;
    setBusy(true);
    setError(null);
    try {
      const detail = session ? await session.finish() : await stopRecording();
      sessionRef.current = null;
      setLiveStream(null);
      setStatus(idleStatus);
      onRecordingChange(false);
      onRecorded(detail);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      finishingRef.current = false;
      setBusy(false);
    }
  }

  const iconFor = (source: CaptureSource) => (source.kind === "window" ? "window" : "monitor");

  return (
    <div className="view record-view">
      <div className="view-header">
        <div>
          <div className="eyebrow">
            <span className={`live-dot ${status.recording ? "is-live" : ""}`} />
            {status.recording ? t("record.eyebrow.recording") : t("record.eyebrow.new")}
          </div>
          <h1>{status.recording ? t("record.title.recording") : t("record.title.ready")}</h1>
          <p className="view-sub">
            {status.recording ? t("record.subtitle.recording") : t("record.subtitle.ready")}
          </p>
        </div>
        <div className="header-actions">
          {debugBuild && (
            <span className="dev-note" title={t("record.devNote")}>{t("record.devNote")}</span>
          )}
          {status.recording && (
            <span className="rec-badge">
              <span className="rec-badge-dot" />
              REC {formatTimer(status.elapsedMs)}
            </span>
          )}
          <button type="button" className="ghost-button" onClick={() => void load()} disabled={status.recording || loading}>
            <Icon name="refresh" size={15} />
            {t("record.refresh")}
          </button>
        </div>
      </div>

      <div className="record-layout">
        <div className="record-main">
          {status.recording ? (
            <div className="live-capture">
              <div className="live-capture-frame">
                {liveStream ? (
                  <video ref={previewRef} autoPlay muted playsInline />
                ) : preview ? (
                  <img src={preview} alt={t("editor.preview")} />
                ) : (
                  <div className="stage-placeholder">
                    <Icon name="monitor" size={34} />
                    <span>{t("record.live.arriving")}</span>
                  </div>
                )}
                <div className="live-hud">
                  <span className="live-hud-dot" />
                  {formatTimer(status.elapsedMs)}
                </div>
                <div className="live-corner">{t("record.live.stats", { frames: status.frameCount, samples: status.cursorSamples })}</div>
              </div>
              <div className="live-actions">
                <div>
                  <div className="live-title">{selected?.title ?? t("record.source.none")}</div>
                  <div className="live-sub">
                    {t("record.live.subtitle", {
                      size: selected ? `${selected.width} × ${selected.height}` : "",
                      fps,
                      cursor: captureCursor ? t("record.live.cursorOn") : t("record.live.cursorOff"),
                    })}
                  </div>
                </div>
              </div>
            </div>
          ) : (
            <>
              <div className="source-tabs">
                <button type="button" className={`tab ${tab === "monitor" ? "is-active" : ""}`} onClick={() => changeTab("monitor")}>
                  <Icon name="monitor" size={16} /> {t("record.tab.screens")}
                </button>
                <button type="button" className={`tab ${tab === "window" ? "is-active" : ""}`} onClick={() => changeTab("window")}>
                  <Icon name="window" size={16} /> {t("record.tab.windows")}
                </button>
                {!isDesktop && <span className="preview-note">{t("record.browserPreview")}</span>}
              </div>

              {loading && <div className="source-empty">{t("record.loadingSources")}</div>}
              {loadError && (
                <div className="inline-error">
                  <Icon name="alert" size={16} /> {loadError}
                </div>
              )}

              {tab === "monitor" ? (
                <div className="source-grid">
                  {filtered.map((source) => (
                    <button
                      key={source.id}
                      type="button"
                      className={`source-card ${selectedId === source.id ? "is-selected" : ""}`}
                      onClick={() => setSelectedId(source.id)}
                    >
                      <span className="source-preview">
                        {source.thumbnail ? (
                          <img src={source.thumbnail} alt={source.title} />
                        ) : (
                          <span className="source-fallback"><Icon name="monitor" size={26} /></span>
                        )}
                        {source.isPrimary && <span className="source-tag">{t("record.primary")}</span>}
                        <span className="source-check"><Icon name="check" size={13} /></span>
                      </span>
                      <span className="source-copy">
                        <span className="source-title">{source.title}</span>
                        <span className="source-sub">{source.width} × {source.height} · {source.kind === "monitor" ? t("record.display") : t("record.window")}</span>
                      </span>
                    </button>
                  ))}
                </div>
              ) : (
                <div className="window-list">
                  {filtered.map((source) => (
                    <button
                      key={source.id}
                      type="button"
                      className={`window-row ${selectedId === source.id ? "is-selected" : ""}`}
                      onClick={() => setSelectedId(source.id)}
                    >
                      <span className="window-icon"><Icon name="window" size={18} /></span>
                      <span className="window-copy">
                        <span className="source-title">{source.title}</span>
                        <span className="source-sub">{source.appName ?? t("record.window")} · {source.width} × {source.height}</span>
                      </span>
                      <span className="window-radio">{selectedId === source.id && <span />}</span>
                    </button>
                  ))}
                  {filtered.length === 0 && <div className="source-empty">{t("record.noWindows")}</div>}
                </div>
              )}
            </>
          )}
        </div>

        <aside className="capture-rail">
          <div className="capture-card">
            <div className="capture-card-head">
              <span className="capture-icon">
                <Icon name={selected ? iconFor(selected) : "monitor"} size={18} />
              </span>
              <div>
                <div className="capture-title">{selected?.title ?? t("record.source.none")}</div>
                <div className="capture-sub">
                  {selected ? `${selected.width} × ${selected.height}` : t("record.source.choose")}
                  {selected?.appName ? ` · ${selected.appName}` : ""}
                </div>
              </div>
            </div>
            <div className="capture-facts">
              <div><span>{t("record.format")}</span><strong>{t("record.framesJpeg", { fps })}</strong></div>
              <div><span>{t("record.autoZoomLabel")}</span><strong>{autoZoom ? t("record.autoZoomFocus", { zoom: targetZoom.toFixed(1) }) : t("record.autoZoomOff")}</strong></div>
              <div><span>{t("record.cursorLabel")}</span><strong>{cursorOverlay ? t("record.cursorMode.overlay") : captureCursor ? t("record.cursorMode.track") : t("record.cursorMode.none")}</strong></div>
              <div><span>{t("record.cameraLabel")}</span><strong>{cameraEnabled ? cameraDevice || t("record.cameraNone") : t("record.cameraOff")}</strong></div>
              <div><span>{t("record.micLabel")}</span><strong>{micEnabled ? micDevice || t("record.micNone") : t("record.micOff")}</strong></div>
              <div><span>{t("record.output")}</span><strong>WebM + FilmCraft .fcproj</strong></div>
            </div>
            {error && (
              <div className="inline-error compact">
                <Icon name="alert" size={15} /> {error}
              </div>
            )}
            <p className="capture-hint">{t("record.hint")}</p>
            {isDesktop && <p className="capture-hint">{t("record.webPickerHint")}</p>}
          </div>

          <div className="tip-card">
            <Icon name="spark" size={16} />
            <div>
              <div className="tip-title">{t("record.tip.title")}</div>
              <p>{t("record.tip.body")}</p>
            </div>
          </div>
        </aside>
      </div>

      <div className="record-dock-stack">
        {optionsOpen && !status.recording && (
          <div className="dock-options">
            <div className="dock-options-head">
              <span>{t("record.optionsTitle")}</span>
              <button type="button" className="icon-button" onClick={() => setOptionsOpen(false)} aria-label={t("common.close")}>
                <Icon name="close" size={14} />
              </button>
            </div>
            <div className="setting-strip">
              <div className="setting-block">
                <span className="setting-label">{t("record.frameRate")}</span>
                <div className="segmented">
                  {[30, 60].map((option) => (
                    <button key={option} type="button" className={fps === option ? "is-active" : ""} onClick={() => setFps(option)}>
                      {t("record.fps", { fps: option })}
                    </button>
                  ))}
                </div>
              </div>
              <div className="setting-block">
                <span className="setting-label">{t("record.cursorTrack")}</span>
                <Switch
                  checked={captureCursor}
                  onChange={setCaptureCursor}
                  label={captureCursor ? t("record.cursorOn") : t("record.cursorOff")}
                />
              </div>
              <div className="setting-block">
                <span className="setting-label">{t("record.autoZoom")}</span>
                <Switch
                  checked={autoZoom}
                  onChange={setAutoZoom}
                  label={autoZoom ? t("record.autoZoomFocus", { zoom: targetZoom.toFixed(1) }) : t("record.autoZoomOff")}
                />
              </div>
              <div className="setting-block">
                <span className="setting-label">{t("record.zoomStrength")}</span>
                <input
                  type="range"
                  min={1.1}
                  max={2.4}
                  step={0.05}
                  value={targetZoom}
                  onChange={(event) => setTargetZoom(Number(event.target.value))}
                  disabled={!autoZoom}
                />
              </div>
              <div className="setting-block">
                <span className="setting-label">{t("record.cursorOverlay")}</span>
                <Switch
                  checked={cursorOverlay}
                  onChange={setCursorOverlay}
                  label={cursorOverlay ? t("record.cursorOverlayOn") : t("record.cursorOverlayOff")}
                />
              </div>
              <div className="setting-block">
                <span className="setting-label">{t("record.cameraLabel")}</span>
                <select
                  className="camera-select"
                  value={cameraDevice}
                  onChange={(event) => setCameraDevice(event.target.value)}
                  disabled={cameraLoading || cameras.length === 0}
                >
                  {cameras.length === 0 && (
                    <option value="">
                      {cameraLoading ? t("record.cameraLoading") : t("record.cameraNone")}
                    </option>
                  )}
                  {cameras.map((device) => (
                    <option key={device} value={device}>
                      {device}
                    </option>
                  ))}
                </select>
              </div>
              <div className="setting-block">
                <span className="setting-label">{t("record.micLabel")}</span>
                <select
                  className="camera-select"
                  value={micDevice}
                  onChange={(event) => setMicDevice(event.target.value)}
                  disabled={micLoading || microphones.length === 0}
                >
                  {microphones.length === 0 && (
                    <option value="">
                      {micLoading ? t("record.micLoading") : t("record.micNone")}
                    </option>
                  )}
                  {microphones.map((device) => (
                    <option key={device} value={device}>
                      {device}
                    </option>
                  ))}
                </select>
              </div>
            </div>
          </div>
        )}

        <button
          type="button"
          className={`dock-record ${status.recording ? "is-stop" : ""}`}
          onClick={() => (status.recording ? void finish() : void begin())}
          disabled={busy || countdownLeft !== null || (!status.recording && !selected)}
          title={status.recording ? t("record.stop") : t("record.start")}
        >
          <Icon name={busy ? "refresh" : status.recording ? "stop" : "record"} size={22} />
        </button>

        <div className="record-dock">
          <select
            className="dock-select"
            value={tab}
            onChange={(event) => changeTab(event.target.value as "monitor" | "window")}
            disabled={status.recording || countdownLeft !== null}
            title={t("record.dock.source")}
          >
            <option value="monitor">{t("record.dock.screen")}</option>
            <option value="window">{t("record.dock.window")}</option>
          </select>
          <span className="dock-divider" />
          <button
            type="button"
            className={`dock-toggle ${micEnabled ? "is-on" : ""}`}
            onClick={() => setMicEnabled((value) => !value)}
            disabled={status.recording || micLoading || microphones.length === 0}
            title={micEnabled ? t("record.dock.micOn") : t("record.dock.micOff")}
            aria-pressed={micEnabled}
          >
            <Icon name="audio" size={17} />
            {micEnabled && <span className="dock-dot" />}
          </button>
          <button
            type="button"
            className={`dock-toggle ${cameraEnabled ? "is-on" : ""}`}
            onClick={() => setCameraEnabled((value) => !value)}
            disabled={status.recording || cameraLoading || cameras.length === 0}
            title={cameraEnabled ? t("record.dock.cameraOn") : t("record.dock.cameraOff")}
            aria-pressed={cameraEnabled}
          >
            <Icon name="camera" size={18} />
            {cameraEnabled && <span className="dock-dot" />}
          </button>
          <div className="dock-menu-wrap">
            <button
              type="button"
              className={`dock-toggle dock-delay ${delayMenu ? "is-open" : ""}`}
              onClick={() => {
                setDelayMenu((value) => !value);
                setOptionsOpen(false);
              }}
              disabled={status.recording || countdownLeft !== null}
              title={t("record.dock.delay")}
            >
              <Icon name="timer" size={16} />
              <span>{delay === 0 ? t("record.delay.none") : t("record.delay.seconds", { value: delay })}</span>
            </button>
            {delayMenu && (
              <div className="dock-popover dock-delay-menu">
                {DELAYS.map((value) => (
                  <button
                    key={value}
                    type="button"
                    className={delay === value ? "is-active" : ""}
                    onClick={() => {
                      setDelay(value);
                      setDelayMenu(false);
                    }}
                  >
                    {value === 0 ? t("record.delay.none") : t("record.delay.seconds", { value })}
                  </button>
                ))}
              </div>
            )}
          </div>
          <button
            type="button"
            className={`dock-toggle ${optionsOpen ? "is-on" : ""}`}
            onClick={() => {
              setOptionsOpen((value) => !value);
              setDelayMenu(false);
            }}
            disabled={status.recording || countdownLeft !== null}
            title={t("record.optionsTitle")}
            aria-pressed={optionsOpen}
          >
            <Icon name="settings" size={17} />
          </button>
          <span className="dock-divider" />
          <button type="button" className="dock-window" onClick={() => windowAction("minimize")} title={t("record.dock.minimize")}>
            <Icon name="minimize" size={15} />
          </button>
          <button type="button" className="dock-window close" onClick={() => windowAction("close")} title={t("record.dock.close")}>
            <Icon name="close" size={15} />
          </button>
        </div>
      </div>

      {countdownLeft !== null && (
        <div className="countdown-overlay">
          <div className="countdown-card">
            <div className="countdown-number">{countdownLeft}</div>
            <div className="countdown-label">{t("record.countdownHint")}</div>
            <button type="button" className="mini-button" onClick={cancelCountdown}>
              {t("common.cancel")}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

function Switch({ checked, onChange, label }: { checked: boolean; onChange: (value: boolean) => void; label: string }) {
  return (
    <button type="button" className={`switch-row ${checked ? "is-on" : ""}`} onClick={() => onChange(!checked)}>
      <span className="switch-track"><span className="switch-thumb" /></span>
      <span className="switch-label">{label}</span>
    </button>
  );
}
