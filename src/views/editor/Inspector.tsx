import { useEffect, useMemo, useState } from "react";
import {
  DEFAULT_BACKGROUND,
  DEFAULT_CAMERA_OVERLAY,
  type AutoZoomConfig,
  type BackgroundConfig,
  type CameraCorner,
  type CameraOverlayConfig,
  type ClipTrim,
  type CursorClickEffect,
  type CursorOverlayConfig,
  type CursorStyle,
  type RecordingDetail,
  type ZoomSegment,
} from "../../lib/api";
import { formatDate, formatDuration } from "../../lib/format";
import { useI18n, type MessageKey } from "../../i18n";
import { Icon } from "../../components/Icons";
import { CursorGlyph } from "../../components/CursorGlyph";

const CURSOR_STYLES: { value: CursorStyle; label: MessageKey }[] = [
  { value: "macos", label: "inspector.cursorStyleMacos" },
  { value: "windows11", label: "inspector.cursorStyleWindows11" },
  { value: "boldOutline", label: "inspector.cursorStyleBold" },
  { value: "dot", label: "inspector.cursorStyleDot" },
];

const CLICK_EFFECTS: { value: CursorClickEffect; label: MessageKey }[] = [
  { value: "none", label: "inspector.clickEffectNone" },
  { value: "ring", label: "inspector.clickEffectRing" },
  { value: "ripple", label: "inspector.clickEffectRipple" },
  { value: "burst", label: "inspector.clickEffectBurst" },
];

const CORNERS: { value: CameraCorner; key: MessageKey }[] = [
  { value: "topLeft", key: "inspector.corner.topLeft" },
  { value: "topRight", key: "inspector.corner.topRight" },
  { value: "bottomLeft", key: "inspector.corner.bottomLeft" },
  { value: "bottomRight", key: "inspector.corner.bottomRight" },
];

const MOTION_PRESETS: {
  key: MessageKey;
  rampMs: number;
  smoothing: number;
}[] = [
  { key: "inspector.motionSnappy", rampMs: 260, smoothing: 0.2 },
  { key: "inspector.motionSmooth", rampMs: 420, smoothing: 0.5 },
  { key: "inspector.motionCinematic", rampMs: 700, smoothing: 0.8 },
];

export function Inspector({
  detail,
  saving,
  timeMs,
  trim,
  segments,
  selectedZoom,
  onApply,
  onReveal,
  onTrimChange,
  onSegmentsChange,
  onSelectZoom,
  onAddZoom,
  onResetZoom,
}: {
  detail: RecordingDetail;
  saving: boolean;
  timeMs: number;
  trim: ClipTrim;
  segments: ZoomSegment[];
  selectedZoom: number | null;
  onApply: (
    autoZoom: AutoZoomConfig,
    cursorOverlay: CursorOverlayConfig,
    background: BackgroundConfig,
    cameraOverlay: CameraOverlayConfig,
  ) => void;
  onReveal: (path?: string | null) => void;
  onTrimChange: (trim: ClipTrim | null) => void;
  onSegmentsChange: (segments: ZoomSegment[]) => void;
  onSelectZoom: (index: number | null) => void;
  onAddZoom: () => void;
  onResetZoom: () => void;
}) {
  const { t } = useI18n();
  const [autoZoom, setAutoZoom] = useState<AutoZoomConfig>(detail.meta.autoZoom);
  const [cursor, setCursor] = useState<CursorOverlayConfig>(detail.meta.cursorOverlay);
  const [background, setBackground] = useState<BackgroundConfig>(
    detail.meta.background ?? DEFAULT_BACKGROUND,
  );
  const [cameraOverlay, setCameraOverlay] = useState<CameraOverlayConfig>(
    detail.meta.cameraOverlay ?? DEFAULT_CAMERA_OVERLAY,
  );

  useEffect(() => {
    setAutoZoom(detail.meta.autoZoom);
    setCursor(detail.meta.cursorOverlay);
    setBackground(detail.meta.background ?? DEFAULT_BACKGROUND);
    setCameraOverlay(detail.meta.cameraOverlay ?? DEFAULT_CAMERA_OVERLAY);
  }, [detail]);

  const dirty = useMemo(
    () =>
      JSON.stringify(autoZoom) !== JSON.stringify(detail.meta.autoZoom) ||
      JSON.stringify(cursor) !== JSON.stringify(detail.meta.cursorOverlay) ||
      JSON.stringify(background) !==
        JSON.stringify(detail.meta.background ?? DEFAULT_BACKGROUND) ||
      JSON.stringify(cameraOverlay) !==
        JSON.stringify(detail.meta.cameraOverlay ?? DEFAULT_CAMERA_OVERLAY),
    [autoZoom, cursor, background, cameraOverlay, detail],
  );

  return (
    <aside className="inspector">
      <div className="inspector-head">
        <div>
          <div className="eyebrow">{t("inspector.eyebrow")}</div>
          <h2>{t("inspector.title")}</h2>
        </div>
        <span className={`dirty-dot ${dirty ? "is-dirty" : ""}`} title={dirty ? t("inspector.unsaved") : t("inspector.saved")} />
      </div>

      <section className="inspector-section">
        <div className="section-title">
          <span><Icon name="zoom" size={15} /> {t("inspector.autoZoom")}</span>
          <MiniSwitch checked={autoZoom.enabled} onChange={(value) => setAutoZoom({ ...autoZoom, enabled: value })} />
        </div>
        <p className="section-note">{t("inspector.autoZoomNote")}</p>
        <SliderRow
          label={t("inspector.targetZoom")}
          value={autoZoom.targetZoom}
          min={1.1}
          max={3}
          step={0.05}
          format={(value) => `${value.toFixed(2)}×`}
          onChange={(value) => setAutoZoom({ ...autoZoom, targetZoom: value })}
          disabled={!autoZoom.enabled}
        />
        <div className="preset-row zoom-presets">
          {[1.25, 1.5, 1.8, 2.2, 3].map((value) => (
            <button
              key={value}
              type="button"
              className={`mini-button ${Math.abs(autoZoom.targetZoom - value) < 0.01 ? "is-active" : ""}`}
              onClick={() => setAutoZoom({ ...autoZoom, targetZoom: value })}
              disabled={!autoZoom.enabled}
            >
              {value}×
            </button>
          ))}
        </div>
        <div className="switch-line">
          <span>{t("inspector.followCursor")}</span>
          <MiniSwitch
            checked={autoZoom.followCursor}
            onChange={(value) => setAutoZoom({ ...autoZoom, followCursor: value })}
            label={t("inspector.followCursor")}
          />
        </div>
        <SliderRow
          label={t("inspector.followMargin")}
          value={Math.min(0.9, Math.max(0.1, 1 - 2 * autoZoom.followMargin))}
          min={0.1}
          max={0.9}
          step={0.02}
          format={(value) => `${Math.round(value * 100)}%`}
          onChange={(value) =>
            setAutoZoom({ ...autoZoom, followMargin: (1 - value) / 2 })
          }
          disabled={!autoZoom.enabled || !autoZoom.followCursor}
        />
        <SliderRow
          label={t("inspector.followDamping")}
          value={autoZoom.followSmoothing}
          min={0}
          max={1}
          step={0.05}
          format={(value) => `${Math.round(value * 100)}%`}
          onChange={(value) => setAutoZoom({ ...autoZoom, followSmoothing: value })}
          disabled={!autoZoom.enabled || !autoZoom.followCursor}
        />
        <p className="section-note">{t("inspector.followNote")}</p>
        <div className="subsection-label">{t("inspector.motionPreset")}</div>
        <div className="preset-row">
          {MOTION_PRESETS.map((preset) => {
            const active =
              Math.abs(autoZoom.rampMs - preset.rampMs) < 10 &&
              Math.abs(autoZoom.followSmoothing - preset.smoothing) < 0.05;
            return (
              <button
                key={preset.key}
                type="button"
                className={`mini-button ${active ? "is-active" : ""}`}
                onClick={() =>
                  setAutoZoom({
                    ...autoZoom,
                    rampMs: preset.rampMs,
                    followSmoothing: preset.smoothing,
                  })
                }
                disabled={!autoZoom.enabled}
              >
                {t(preset.key)}
              </button>
            );
          })}
        </div>
        <SliderRow
          label={t("inspector.padding")}
          value={autoZoom.padding}
          min={0}
          max={0.4}
          step={0.01}
          format={(value) => `${Math.round(value * 100)}%`}
          onChange={(value) => setAutoZoom({ ...autoZoom, padding: value })}
          disabled={!autoZoom.enabled}
        />
        <SliderRow
          label={t("inspector.ease")}
          value={autoZoom.rampMs}
          min={120}
          max={1200}
          step={20}
          format={(value) => `${Math.round(value)} ms`}
          onChange={(value) => setAutoZoom({ ...autoZoom, rampMs: value })}
          disabled={!autoZoom.enabled}
        />
        <SliderRow
          label={t("inspector.idleSplit")}
          value={autoZoom.idleSplitMs}
          min={600}
          max={6000}
          step={100}
          format={(value) => `${(value / 1000).toFixed(1)} s`}
          onChange={(value) => setAutoZoom({ ...autoZoom, idleSplitMs: value })}
          disabled={!autoZoom.enabled}
        />
        <SliderRow
          label={t("inspector.minHold")}
          value={autoZoom.minHoldMs}
          min={100}
          max={2000}
          step={50}
          format={(value) => `${Math.round(value)} ms`}
          onChange={(value) => setAutoZoom({ ...autoZoom, minHoldMs: value })}
          disabled={!autoZoom.enabled}
        />
        <div className="inspector-stat">
          <span>{t("inspector.plannedWindows")}</span>
          <strong>{segments.length}</strong>
        </div>
      </section>

      <section className="inspector-section">
        <div className="section-title">
          <span><Icon name="cursor" size={15} /> {t("inspector.cursor")}</span>
          <MiniSwitch checked={cursor.enabled} onChange={(value) => setCursor({ ...cursor, enabled: value })} />
        </div>
        <p className="section-note">{t("inspector.cursorNote")}</p>

        <div className="subsection-label">{t("inspector.cursorStyle")}</div>
        <div className="cursor-style-grid">
          {CURSOR_STYLES.map((style) => (
            <button
              key={style.value}
              type="button"
              className={`cursor-style-card ${cursor.style === style.value ? "is-active" : ""}`}
              onClick={() => setCursor({ ...cursor, style: style.value })}
              disabled={!cursor.enabled}
            >
              <span className="cursor-style-preview">
                <CursorGlyph style={style.value} />
              </span>
              <span>{t(style.label)}</span>
            </button>
          ))}
        </div>

        <SliderRow
          label={t("inspector.dotSize")}
          value={cursor.sizePx}
          min={12}
          max={80}
          step={1}
          format={(value) => `${Math.round(value)} px`}
          onChange={(value) => setCursor({ ...cursor, sizePx: value })}
          disabled={!cursor.enabled}
        />
        <SliderRow
          label={t("inspector.smoothing")}
          value={cursor.smoothing}
          min={0}
          max={1}
          step={0.05}
          format={(value) => `${Math.round(value * 100)}%`}
          onChange={(value) => setCursor({ ...cursor, smoothing: value })}
          disabled={!cursor.enabled}
        />

        <div className="subsection-label">{t("inspector.clickEffect")}</div>
        <div className="preset-row">
          {CLICK_EFFECTS.map((effect) => (
            <button
              key={effect.value}
              type="button"
              className={`mini-button ${cursor.clickEffect === effect.value ? "is-active" : ""}`}
              onClick={() => setCursor({ ...cursor, clickEffect: effect.value })}
              disabled={!cursor.enabled}
            >
              {t(effect.label)}
            </button>
          ))}
        </div>
        {cursor.clickEffect !== "none" && (
          <>
            <label className="color-row">
              <span>{t("inspector.clickColor")}</span>
              <input
                type="color"
                value={toHex(cursor.clickEffectColor)}
                onChange={(event) =>
                  setCursor({ ...cursor, clickEffectColor: fromHex(event.target.value) })
                }
                disabled={!cursor.enabled}
              />
            </label>
            <SliderRow
              label={t("inspector.clickSize")}
              value={cursor.clickEffectScale}
              min={0.5}
              max={2}
              step={0.05}
              format={(value) => `${value.toFixed(2)}×`}
              onChange={(value) => setCursor({ ...cursor, clickEffectScale: value })}
              disabled={!cursor.enabled}
            />
            <SliderRow
              label={t("inspector.clickOpacity")}
              value={cursor.clickEffectOpacity}
              min={0}
              max={1}
              step={0.05}
              format={(value) => `${Math.round(value * 100)}%`}
              onChange={(value) => setCursor({ ...cursor, clickEffectOpacity: value })}
              disabled={!cursor.enabled}
            />
            <SliderRow
              label={t("inspector.clickDuration")}
              value={cursor.clickEffectDurationMs}
              min={120}
              max={1200}
              step={10}
              format={(value) => `${Math.round(value)} ms`}
              onChange={(value) => setCursor({ ...cursor, clickEffectDurationMs: value })}
              disabled={!cursor.enabled}
            />
          </>
        )}

        <div className="switch-line">
          <span>{t("inspector.clickBounce")}</span>
          <MiniSwitch
            checked={cursor.clickBounce > 0}
            onChange={(value) => setCursor({ ...cursor, clickBounce: value ? 0.25 : 0 })}
            label={t("inspector.clickBounce")}
          />
        </div>
        {cursor.clickBounce > 0 && (
          <>
            <SliderRow
              label={t("inspector.clickBounceStrength")}
              value={cursor.clickBounce}
              min={0.05}
              max={2}
              step={0.05}
              format={(value) => `${value.toFixed(2)}×`}
              onChange={(value) => setCursor({ ...cursor, clickBounce: value })}
              disabled={!cursor.enabled}
            />
            <SliderRow
              label={t("inspector.clickBounceSpeed")}
              value={cursor.clickBounceDurationMs}
              min={60}
              max={500}
              step={5}
              format={(value) => `${Math.round(value)} ms`}
              onChange={(value) => setCursor({ ...cursor, clickBounceDurationMs: value })}
              disabled={!cursor.enabled}
            />
          </>
        )}

        <SliderRow
          label={t("inspector.cursorSway")}
          value={cursor.sway}
          min={0}
          max={2}
          step={0.05}
          format={(value) => (value <= 0 ? t("inspector.off") : `${value.toFixed(2)}×`)}
          onChange={(value) => setCursor({ ...cursor, sway: value })}
          disabled={!cursor.enabled}
        />

        <div className="switch-line">
          <span>{t("inspector.hideIdle")}</span>
          <MiniSwitch
            checked={cursor.hideWhenIdleMs !== null}
            onChange={(value) => setCursor({ ...cursor, hideWhenIdleMs: value ? 2500 : null })}
          />
        </div>
        <div className="inspector-stat">
          <span>{t("inspector.cursorSamples")}</span>
          <strong>{detail.meta.cursor.length}</strong>
        </div>
      </section>

      <section className="inspector-section">
        <div className="section-title">
          <span><Icon name="film" size={15} /> {t("inspector.background")}</span>
          <MiniSwitch
            checked={background.enabled}
            onChange={(value) => setBackground({ ...background, enabled: value })}
            label={t("inspector.backgroundOn")}
          />
        </div>
        <p className="section-note">{t("inspector.backgroundNote")}</p>
        <SliderRow
          label={t("inspector.screenSize")}
          value={background.inset}
          min={0.8}
          max={1}
          step={0.01}
          format={(value) => `${Math.round(value * 100)}%`}
          onChange={(value) => setBackground({ ...background, inset: value })}
          disabled={!background.enabled}
        />
        <div className="switch-line">
          <span>{t("inspector.backgroundPhoto")}</span>
          <div className="segmented compact">
            <button
              type="button"
              className={background.mode === "blur" ? "is-active" : ""}
              onClick={() => setBackground({ ...background, mode: "blur" })}
              disabled={!background.enabled}
            >
              {t("inspector.backgroundBlur")}
            </button>
            <button
              type="button"
              className={background.mode === "color" ? "is-active" : ""}
              onClick={() => setBackground({ ...background, mode: "color" })}
              disabled={!background.enabled}
            >
              {t("inspector.backgroundColor")}
            </button>
          </div>
        </div>
        {background.mode === "color" && (
          <label className="color-row">
            <span>{t("inspector.backgroundColor")}</span>
            <input
              type="color"
              value={toHex(background.color)}
              onChange={(event) =>
                setBackground({ ...background, color: fromHex(event.target.value) })
              }
              disabled={!background.enabled}
            />
          </label>
        )}
        <SliderRow
          label={t("inspector.frameRadius")}
          value={background.radius}
          min={0}
          max={0.06}
          step={0.002}
          format={(value) => `${(value * 100).toFixed(1)}%`}
          onChange={(value) => setBackground({ ...background, radius: value })}
          disabled={!background.enabled}
        />
      </section>

      <section className="inspector-section">
        <div className="section-title">
          <span><Icon name="record" size={15} /> {t("inspector.camera")}</span>
          {detail.meta.camera && (
            <MiniSwitch
              checked={cameraOverlay.enabled}
              onChange={(value) => setCameraOverlay({ ...cameraOverlay, enabled: value })}
              label={t("inspector.camera")}
            />
          )}
        </div>
        {detail.meta.camera ? (
          <>
            <p className="section-note">{t("inspector.cameraNote")}</p>
            <div className="subsection-label">{t("inspector.cameraCorner")}</div>
            <div className="corner-grid">
              {CORNERS.map((corner) => (
                <button
                  key={corner.value}
                  type="button"
                  className={`corner-button ${cameraOverlay.corner === corner.value ? "is-active" : ""}`}
                  onClick={() => setCameraOverlay({ ...cameraOverlay, corner: corner.value })}
                  disabled={!cameraOverlay.enabled}
                >
                  {t(corner.key)}
                </button>
              ))}
            </div>
            <div className="switch-line">
              <span>{t("inspector.cameraShape")}</span>
              <div className="segmented compact">
                <button
                  type="button"
                  className={cameraOverlay.shape === "circle" ? "is-active" : ""}
                  onClick={() => setCameraOverlay({ ...cameraOverlay, shape: "circle" })}
                  disabled={!cameraOverlay.enabled}
                >
                  {t("inspector.shape.circle")}
                </button>
                <button
                  type="button"
                  className={cameraOverlay.shape === "rounded" ? "is-active" : ""}
                  onClick={() => setCameraOverlay({ ...cameraOverlay, shape: "rounded" })}
                  disabled={!cameraOverlay.enabled}
                >
                  {t("inspector.shape.rounded")}
                </button>
              </div>
            </div>
            <SliderRow
              label={t("inspector.cameraSize")}
              value={cameraOverlay.size}
              min={0.08}
              max={0.32}
              step={0.01}
              format={(value) => `${Math.round(value * 100)}%`}
              onChange={(value) => setCameraOverlay({ ...cameraOverlay, size: value })}
              disabled={!cameraOverlay.enabled}
            />
            <SliderRow
              label={t("inspector.cameraMargin")}
              value={cameraOverlay.margin}
              min={0}
              max={0.1}
              step={0.005}
              format={(value) => `${(value * 100).toFixed(1)}%`}
              onChange={(value) => setCameraOverlay({ ...cameraOverlay, margin: value })}
              disabled={!cameraOverlay.enabled}
            />
            {cameraOverlay.shape === "rounded" && (
              <SliderRow
                label={t("inspector.cameraRadius")}
                value={cameraOverlay.radius}
                min={0.03}
                max={0.5}
                step={0.01}
                format={(value) => `${Math.round(value * 100)}%`}
                onChange={(value) => setCameraOverlay({ ...cameraOverlay, radius: value })}
                disabled={!cameraOverlay.enabled}
              />
            )}
            <div className="switch-line">
              <span>{t("inspector.mirror")}</span>
              <MiniSwitch
                checked={cameraOverlay.mirror}
                onChange={(value) => setCameraOverlay({ ...cameraOverlay, mirror: value })}
                label={t("inspector.mirror")}
              />
            </div>
          </>
        ) : (
          <p className="section-note">{t("inspector.noCamera")}</p>
        )}
      </section>

      <section className="inspector-section">
        <div className="section-title"><span><Icon name="trim" size={15} /> {t("inspector.trim")}</span></div>
        <p className="section-note">{t("inspector.trimNote")}</p>
        <div className="inspector-stat">
          <span>{t("inspector.trim")}</span>
          <strong>{formatDuration(trim.startMs)} – {formatDuration(trim.endMs)}</strong>
        </div>
        <div className="inspector-button-row">
          <button
            type="button"
            className="mini-button"
            onClick={() => onTrimChange({ startMs: Math.min(timeMs, trim.endMs - 100), endMs: trim.endMs })}
          >
            {t("inspector.setIn")}
          </button>
          <button
            type="button"
            className="mini-button"
            onClick={() => onTrimChange({ startMs: trim.startMs, endMs: Math.max(timeMs, trim.startMs + 100) })}
          >
            {t("inspector.setOut")}
          </button>
          <button type="button" className="mini-button" onClick={() => onTrimChange(null)}>
            {t("inspector.resetTrim")}
          </button>
        </div>
        <p className="section-note">{t("timeline.trimHint")}</p>
      </section>

      <section className="inspector-section">
        <div className="section-title"><span><Icon name="zoom" size={15} /> {t("inspector.zoomBlocks")}</span></div>
        <p className="section-note">{t("inspector.zoomBlocksNote")}</p>
        <div className="zoom-block-list">
          {segments.map((segment, index) => (
            <div key={`${index}-${segment.startMs}`} className={`zoom-block ${selectedZoom === index ? "is-selected" : ""}`}>
              <button type="button" className="zoom-block-main" onClick={() => onSelectZoom(index)}>
                <span>{t("inspector.blockRange", { start: formatDuration(segment.startMs), end: formatDuration(segment.endMs) })}</span>
                <strong>{segment.zoom.toFixed(2)}×</strong>
              </button>
              <button
                type="button"
                className="icon-button danger"
                title={t("inspector.deleteBlock")}
                onClick={() => onSegmentsChange(segments.filter((_, i) => i !== index))}
              >
                <Icon name="trash" size={13} />
              </button>
            </div>
          ))}
          {segments.length === 0 && <div className="lane-empty static">{t("timeline.noZoom")}</div>}
        </div>
        <div className="inspector-button-row">
          <button type="button" className="mini-button" onClick={onAddZoom}>
            <Icon name="zoom" size={13} /> {t("inspector.addBlock")}
          </button>
          <button type="button" className="mini-button" onClick={onResetZoom}>
            <Icon name="refresh" size={13} /> {t("inspector.resetBlocks")}
          </button>
        </div>
      </section>

      <section className="inspector-section project-section">
        <div className="section-title"><span><Icon name="film" size={15} /> {t("inspector.project")}</span></div>
        <div className="project-path" title={detail.projectPath ?? ""}>
          {detail.projectPath ?? "—"}
        </div>
        <div className="project-meta">
          {detail.meta.width} × {detail.meta.height} · {detail.meta.fps} fps · {formatDate(detail.meta.startedAt)}
        </div>
        <button type="button" className="mini-button wide" onClick={() => onReveal(detail.projectPath)}>
          <Icon name="folder" size={14} /> {t("inspector.showProject")}
        </button>
        <p className="section-note">{t("inspector.projectNote")}</p>
      </section>

      <button
        type="button"
        className="primary-button wide inspector-apply"
        disabled={!dirty || saving}
        onClick={() => onApply(autoZoom, cursor, background, cameraOverlay)}
      >
        <Icon name={saving ? "refresh" : "check"} size={16} />
        {saving ? t("inspector.applying") : dirty ? t("inspector.apply") : t("inspector.upToDate")}
      </button>
    </aside>
  );
}

function toHex(color: [number, number, number]): string {
  return `#${color.map((value) => value.toString(16).padStart(2, "0")).join("")}`;
}

function fromHex(value: string): [number, number, number] {
  const number = Number.parseInt(value.replace("#", ""), 16);
  return [(number >> 16) & 255, (number >> 8) & 255, number & 255];
}

function MiniSwitch({
  checked,
  onChange,
  label,
}: {
  checked: boolean;
  onChange: (value: boolean) => void;
  label?: string;
}) {
  return (
    <button
      type="button"
      className={`mini-switch ${checked ? "is-on" : ""}`}
      onClick={() => onChange(!checked)}
      aria-pressed={checked}
      aria-label={label}
      title={label}
    >
      <span className="mini-switch-thumb" />
    </button>
  );
}

function SliderRow({
  label,
  value,
  min,
  max,
  step,
  format,
  onChange,
  disabled,
}: {
  label: string;
  value: number;
  min: number;
  max: number;
  step: number;
  format: (value: number) => string;
  onChange: (value: number) => void;
  disabled?: boolean;
}) {
  return (
    <label className={`slider-row ${disabled ? "is-disabled" : ""}`}>
      <span className="slider-label">{label}</span>
      <span className="slider-value">{format(value)}</span>
      <input
        type="range"
        min={min}
        max={max}
        step={step}
        value={value}
        disabled={disabled}
        onChange={(event) => onChange(Number(event.target.value))}
      />
    </label>
  );
}
