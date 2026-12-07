import type { CursorStyle } from "../lib/api";

/** Our own pointer drawings; only the interaction ideas are borrowed from Recordly. */
const ARROW = "M2 2 L2 29 L9 22 L13 32 L18 30 L14 21 L24 20 Z";

export function CursorGlyph({
  style,
  className,
}: {
  style: CursorStyle;
  className?: string;
}) {
  if (style === "dot") {
    return <span className={`cursor-dot-glyph ${className ?? ""}`} />;
  }
  const windows = style === "windows11";
  const bold = style === "boldOutline";
  return (
    <svg
      viewBox="0 0 26 34"
      className={`cursor-arrow ${className ?? ""}`}
      aria-hidden="true"
      focusable="false"
    >
      <path
        d={ARROW}
        fill={windows ? "#ffffff" : "#111111"}
        stroke={windows ? "#101010" : "#ffffff"}
        strokeWidth={bold ? 4.4 : 2.2}
        strokeLinejoin="round"
        paintOrder="stroke"
      />
    </svg>
  );
}
