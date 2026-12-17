import type { CSSProperties } from "react";
import type { Provider } from "@/lib/types";

// Same marks as the taskbar readout (src-tauri/assets, copied to public/brands).
// The Simple Icons SVGs are single-color shapes, tinted here through a CSS mask.

export function ProviderLogo({
  provider,
  size = 20,
  className = "",
}: {
  provider: Provider;
  size?: number;
  className?: string;
}) {
  if (provider === "agy") {
    return (
      <span
        aria-hidden
        style={{ width: size, height: size }}
        className={`agy-logo inline-block shrink-0 bg-[url(/brands/agy.png)] bg-contain bg-center bg-no-repeat ${className}`}
      />
    );
  }
  const url = `url(/brands/${provider === "claude" ? "claude" : "openai"}.svg)`;
  const style: CSSProperties = {
    width: size,
    height: size,
    maskImage: url,
    WebkitMaskImage: url,
    maskSize: "contain",
    WebkitMaskSize: "contain",
    maskRepeat: "no-repeat",
    WebkitMaskRepeat: "no-repeat",
  };
  return (
    <span
      aria-hidden
      style={style}
      className={`brand-logo inline-block ${provider === "claude" ? "bg-claude" : "bg-codex"} ${className}`}
    />
  );
}

/** Brand logo on a soft brand-tinted tile (28px, or 34px when `large`). */
export function BrandMark({
  provider,
  large = false,
  dim = false,
}: {
  provider: Provider;
  large?: boolean;
  dim?: boolean;
}) {
  return (
    <span aria-hidden className={`brand-mark ${provider}${large ? " lg" : ""}${dim ? " dim" : ""}`}>
      <ProviderLogo provider={provider} size={large ? 19 : 16} />
    </span>
  );
}
